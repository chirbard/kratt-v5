// Based on agent-client-protocol 3.5.0's yolo_one_shot_client.rs (Apache-2.0).
// Keep its typed v1 lifecycle; permission decisions belong to the brief policy.
use std::time::{Duration, Instant};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, InitializeRequest, NewSessionRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionNotification,
};
use agent_client_protocol::{Agent, ConnectionTo, LineDirection};
use serde_json::json;

use crate::events::Shared;
use crate::status::State;
use crate::{MainResult, brief::Brief, cli::Options, configuration, events};

pub struct Outcome {
    pub state: State,
    pub stop_reason: Option<String>,
    pub detail: Option<String>,
}

pub fn validate_mode(agent: &str, mode: &str) -> MainResult<()> {
    configuration::validate_mode(agent, mode)
}

pub async fn connect(options: &Options, brief: Brief, shared: &Shared) -> MainResult<Outcome> {
    if let Some(mode) = &options.mode {
        configuration::validate_mode(&options.agent, mode)?;
    }
    let logging = shared.clone();
    let agent = options.agent.clone();
    let process = options
        .process(options.mode.as_deref() == Some("read-only"))
        .with_debug(move |line, direction| {
            observe(line, direction, &agent, &logging);
        });
    let permissions = shared.clone();
    let repo = options.repo.clone();
    let policy = brief.policy;
    let session_id = options.session_id.clone();
    let mut outcome = None;
    let output = &mut outcome;
    agent_client_protocol::Client
        .builder()
        .on_receive_notification(
            async move |_notification: SessionNotification, _cx| Ok(()),
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _cx| {
                responder.respond(rpc(permission(request, &policy, &repo, &permissions))?)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(process, |connection: ConnectionTo<Agent>| async move {
            *output = Some(drive(&connection, options, brief.text, session_id, shared).await);
            rpc(capture_processes(shared))?;
            Ok(())
        })
        .await?;
    match outcome {
        Some(outcome) => outcome,
        None => Err("ACP connection closed before starting a turn".into()),
    }
}

fn capture_processes(shared: &Shared) -> MainResult<()> {
    match crate::processes::snapshot() {
        Ok(table) => events::lock(shared)?.final_process_table = table,
        Err(error) => events::lock(shared)?.error = Some(error.to_string()),
    }
    Ok(())
}

// Capture streamed state at the wire boundary: a crashing process can end the
// SDK driver before it dispatches notifications already read from stdout.
fn observe(line: &str, direction: LineDirection, agent: &str, shared: &Shared) {
    let incoming = matches!(direction, LineDirection::Stdout);
    if let Ok(mut journal) = shared.lock() {
        journal.wire(line, direction);
    }
    if !incoming {
        return;
    }
    let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
        return;
    };
    if message["method"] != "session/update" {
        return;
    }
    let Ok(notification) = serde_json::from_value(message["params"].clone()) else {
        return;
    };
    if let Err(error) = update(notification, agent, shared)
        && let Ok(mut journal) = shared.lock()
    {
        journal.error = Some(error.to_string());
    }
}

fn rpc<Output>(result: MainResult<Output>) -> agent_client_protocol::Result<Output> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => Err(agent_client_protocol::Error::internal_error().data(error.to_string())),
    }
}

fn update(notification: SessionNotification, agent: &str, shared: &Shared) -> MainResult<()> {
    update_at(notification, agent, shared, Instant::now())
}

fn update_at(
    notification: SessionNotification,
    agent: &str,
    shared: &Shared,
    now: Instant,
) -> MainResult<()> {
    let update = serde_json::to_value(notification.update)?;
    let mut journal = events::lock(shared)?;
    if journal.session.as_ref() != Some(&notification.session_id) {
        return Ok(());
    }
    journal.last_update = now;
    if journal.replaying {
        return Ok(());
    }
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => {
            if !journal.message_open {
                journal.text.clear();
            }
            journal.message_open = true;
            if let Some(text) = update["content"]["text"].as_str() {
                journal.text.push_str(text);
            }
        }
        Some("tool_call" | "tool_call_update" | "agent_thought_chunk") => {
            journal.message_open = false;
            journal.merge_tool(&update);
        }
        _ => {}
    }
    journal.check()?;
    drop(journal);
    configuration::remember(&update, agent, shared)
}

fn permission(
    request: RequestPermissionRequest,
    policy: &crate::policy::Policy,
    repo: &std::path::Path,
    shared: &Shared,
) -> MainResult<RequestPermissionResponse> {
    let mut journal = events::lock(shared)?;
    let tool = journal.merge_tool(&serde_json::to_value(request.tool_call)?);
    let mut decision = policy.decide(&tool, repo);
    let mut outcome = RequestPermissionOutcome::Cancelled;
    let desired = if decision.allowed {
        "allow_once"
    } else {
        "reject_once"
    };
    if !journal.cancelling && journal.session.as_ref() == Some(&request.session_id) {
        for option in request.options {
            if serde_json::to_value(option.kind)? == desired {
                decision.option_id = Some(option.option_id.to_string());
                outcome = RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                    option.option_id,
                ));
                break;
            }
        }
    }
    if decision.option_id.is_none() {
        decision.allowed = false;
        decision.rule =
            "reject: cancelled, wrong session, or required once option not offered".into();
    }
    journal.record(json!({"type":"permission", "decision":decision}));
    journal.decisions.push(decision);
    journal.check()?;
    Ok(RequestPermissionResponse::new(outcome))
}

async fn flow(
    connection: &ConnectionTo<Agent>,
    options: &Options,
    text: String,
    session_id: Option<String>,
    shared: &Shared,
) -> MainResult<Outcome> {
    let (session, response) = match session_id {
        Some(session) => (
            session.clone().into(),
            reopen_session(connection, options, &session, shared).await?,
        ),
        None => {
            let response = new_session(connection, options).await?;
            (response.session_id.clone(), serde_json::to_value(response)?)
        }
    };
    events::lock(shared)?.session = Some(session.clone());
    configuration::apply(connection, &session, response, options, shared).await?;
    crate::turns::run(connection, session, text, shared).await
}

async fn reopen_session(
    connection: &ConnectionTo<Agent>,
    options: &Options,
    session: &str,
    shared: &Shared,
) -> MainResult<serde_json::Value> {
    {
        let mut journal = events::lock(shared)?;
        journal.session = Some(session.to_owned().into());
        journal.replaying = true;
    }
    let value = initialize(connection).await?;
    let method = reopen_method(&value["agentCapabilities"])?;
    let response = if method == "resume" {
        serde_json::to_value(
            connection
                .send_request(
                    agent_client_protocol::schema::v1::ResumeSessionRequest::new(
                        session.to_owned(),
                        &options.repo,
                    ),
                )
                .block_task()
                .await?,
        )?
    } else {
        serde_json::to_value(
            connection
                .send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                    session.to_owned(),
                    &options.repo,
                ))
                .block_task()
                .await?,
        )?
    };
    events::lock(shared)?.replaying = false;
    let mut response = response;
    response["sessionId"] = json!(session);
    Ok(response)
}

fn reopen_method(caps: &serde_json::Value) -> MainResult<&'static str> {
    if !caps["sessionCapabilities"]["resume"].is_null() {
        return Ok("resume");
    }
    if caps["loadSession"] == true {
        return Ok("load");
    }
    Err("agent can't reopen sessions".into())
}

async fn initialize(connection: &ConnectionTo<Agent>) -> MainResult<serde_json::Value> {
    let initialized = connection
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await?;
    validate_protocol(initialized.protocol_version)?;
    Ok(serde_json::to_value(initialized)?)
}

fn validate_protocol(version: ProtocolVersion) -> MainResult<()> {
    if version != ProtocolVersion::V1 {
        return Err("agent did not negotiate ACP v1".into());
    }
    Ok(())
}

async fn new_session(
    connection: &ConnectionTo<Agent>,
    options: &Options,
) -> MainResult<agent_client_protocol::schema::v1::NewSessionResponse> {
    initialize(connection).await?;
    let response = connection
        .send_request(NewSessionRequest::new(options.repo.clone()))
        .block_task()
        .await?;
    Ok(response)
}

async fn drive(
    connection: &ConnectionTo<Agent>,
    options: &Options,
    text: String,
    session_id: Option<String>,
    shared: &Shared,
) -> MainResult<Outcome> {
    let turn = flow(connection, options, text, session_id, shared);
    tokio::pin!(turn);
    let (state, detail) = tokio::select! {
        result = &mut turn => return result,
        result = watchdog(options, shared) => (State::Stalled, result?),
        result = tokio::signal::ctrl_c() => { result?; (State::Cancelled, "interrupted by SIGINT".into()) },
    };
    events::lock(shared)?.termination = Some((state, detail.clone()));
    cancel(connection, shared)?;
    // Keep polling: the agent can acknowledge cancellation and late permission
    // requests must receive cancelled. Expiry drops the SDK's process-group guard.
    let stop_reason = match tokio::time::timeout(options.grace, &mut turn).await {
        Ok(Ok(outcome)) => outcome.stop_reason,
        _ => None,
    };
    Ok(Outcome {
        state,
        stop_reason,
        detail: Some(detail),
    })
}

async fn watchdog(options: &Options, shared: &Shared) -> MainResult<String> {
    let started = Instant::now();
    loop {
        let idle = {
            let journal = events::lock(shared)?;
            journal.check()?;
            journal.last_update + options.idle
        };
        if let Some(reason) = deadline(Instant::now(), started, idle, options.total) {
            return Ok(reason.into());
        }
        tokio::time::sleep_until(std::cmp::min(idle, started + options.total).into()).await;
    }
}

// The caller supplies both the clock and the last observed update deadline.
fn deadline(
    now: Instant,
    started: Instant,
    idle: Instant,
    total: Duration,
) -> Option<&'static str> {
    if now >= started + total {
        return Some("total deadline exceeded");
    }
    if now >= idle {
        return Some("idle deadline exceeded (no session/update)");
    }
    None
}

fn cancel(connection: &ConnectionTo<Agent>, shared: &Shared) -> MainResult<()> {
    let mut journal = events::lock(shared)?;
    journal.cancelling = true;
    if let Some(session) = &journal.session {
        connection.send_notification(CancelNotification::new(session.clone()))?;
    }
    journal.record(json!({"type":"cancellation", "reason":"runner deadline or interrupt"}));
    journal.check()
}

#[cfg(test)]
mod tests {
    use super::reopen_method;
    use crate::MainResult;
    use serde_json::json;

    #[test]
    fn resume_takes_precedence_over_load_and_neither_fails() -> MainResult<()> {
        assert_eq!(
            reopen_method(&json!({"sessionCapabilities":{"resume":{}},"loadSession":true}))?,
            "resume"
        );
        assert_eq!(reopen_method(&json!({"loadSession":true}))?, "load");
        assert!(reopen_method(&json!({})).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod decision_tests {
    use super::{deadline, permission, update_at, validate_protocol};
    use crate::{MainResult, events, policy::Policy};
    use agent_client_protocol::schema::ProtocolVersion;
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    fn deadlines_take_a_clock_and_total_wins_even_with_progress() {
        let start = Instant::now();
        let total = Duration::from_secs(200);
        let idle = start + Duration::from_secs(20);
        assert_eq!(deadline(start, start, idle, total), None);
        assert!(
            deadline(idle, start, idle, total)
                .unwrap_or_default()
                .contains("idle deadline")
        );
        let later = start + total;
        assert!(
            deadline(later, start, later + total, total)
                .unwrap_or_default()
                .contains("total deadline")
        );
        assert!(
            deadline(later, start, idle, total)
                .unwrap_or_default()
                .contains("total deadline")
        );
    }

    #[test]
    fn protocol_v2_fails_before_a_session_can_start() -> MainResult<()> {
        assert!(validate_protocol(ProtocolVersion::V1).is_ok());
        assert!(validate_protocol(serde_json::from_value(json!(2))?).is_err());
        Ok(())
    }

    fn request(
        options: serde_json::Value,
    ) -> MainResult<agent_client_protocol::schema::v1::RequestPermissionRequest> {
        Ok(serde_json::from_value(json!({
            "sessionId":"same", "toolCall":{"toolCallId":"command"}, "options":options
        }))?)
    }

    #[test]
    fn permissions_use_only_once_options_and_merge_partial_tools() -> MainResult<()> {
        let shared = events::Journal::memory(Instant::now());
        let mut policy = Policy::default();
        policy.allow_commands.push("git commit".into());
        {
            let mut journal = events::lock(&shared)?;
            journal.session = Some("same".into());
            journal.merge_tool(&json!({"toolCallId":"command","kind":"execute",
                "rawInput":{"command":"git commit -m proof"}}));
        }
        for (kind, expected) in [("allow_always", None), ("allow_once", Some("once"))] {
            let response = permission(
                request(json!([{"optionId":"once","kind":kind,"name":"Yes"}]))?,
                &policy,
                std::path::Path::new("/unused"),
                &shared,
            )?;
            let response = serde_json::to_value(response)?;
            let journal = events::lock(&shared)?;
            let decision = journal.decisions.last().ok_or("missing audit")?;
            assert_eq!(decision.option_id.as_deref(), expected);
            assert_eq!(decision.allowed, expected.is_some());
            if expected.is_none() {
                assert_eq!(response["outcome"]["outcome"], "cancelled");
                assert!(decision.rule.contains("required once option not offered"));
            } else {
                assert_eq!(response["outcome"]["optionId"], "once");
                assert_eq!(decision.rule, "policy.allow_commands: git commit");
            }
        }
        Ok(())
    }

    #[test]
    fn rejection_wrong_session_and_cancellation_fail_closed() -> MainResult<()> {
        let shared = events::Journal::memory(Instant::now());
        for (session, cancelling, selected) in [
            ("same", false, true),
            ("wrong", false, false),
            ("same", true, false),
        ] {
            {
                let mut journal = events::lock(&shared)?;
                journal.session = Some(session.to_owned().into());
                journal.cancelling = cancelling;
            }
            let response = permission(
                request(json!([
                    {"optionId":"persist","kind":"reject_always","name":"Never"},
                    {"optionId":"no-once","kind":"reject_once","name":"No"}
                ]))?,
                &Policy::default(),
                std::path::Path::new("/unused"),
                &shared,
            )?;
            let response = serde_json::to_value(response)?;
            assert_eq!(
                response["outcome"]["outcome"],
                if selected { "selected" } else { "cancelled" }
            );
            let journal = events::lock(&shared)?;
            let decision = journal.decisions.last().ok_or("missing rejection")?;
            assert!(!decision.allowed);
            if selected {
                assert_eq!(response["outcome"]["optionId"], "no-once");
                assert_eq!(decision.option_id.as_deref(), Some("no-once"));
            }
        }
        Ok(())
    }

    fn notification(
        session: &str,
        kind: &str,
        text: &str,
    ) -> MainResult<agent_client_protocol::schema::v1::SessionNotification> {
        Ok(serde_json::from_value(
            json!({"sessionId":session,"update":{
                "sessionUpdate":kind,"content":{"type":"text","text":text}
            }}),
        )?)
    }

    #[test]
    fn text_is_not_completion_and_replay_or_private_text_stays_out() -> MainResult<()> {
        let start = Instant::now();
        let shared = events::Journal::memory(start);
        events::lock(&shared)?.session = Some("same".into());
        for (kind, text) in [
            ("agent_message_chunk", "Intermediate commentary"),
            ("agent_thought_chunk", "Private reasoning"),
            ("agent_message_chunk", "Final "),
            ("agent_message_chunk", "handover.\n"),
        ] {
            update_at(notification("same", kind, text)?, "codex", &shared, start)?;
        }
        let later = start + Duration::from_secs(200);
        update_at(
            notification("wrong", "agent_message_chunk", "wrong")?,
            "codex",
            &shared,
            later,
        )?;
        {
            let mut journal = events::lock(&shared)?;
            assert_eq!(journal.text, "Final handover.\n");
            assert!(journal.completion_reason.is_none());
            assert_eq!(journal.last_update, start);
            journal.replaying = true;
        }
        update_at(
            notification("same", "agent_message_chunk", "REPLAY MUST")?,
            "codex",
            &shared,
            later,
        )?;
        let journal = events::lock(&shared)?;
        assert_eq!(journal.text, "Final handover.\n");
        assert_eq!(journal.last_update, later);
        Ok(())
    }
}
