// Based on agent-client-protocol 3.5.0's yolo_one_shot_client.rs (Apache-2.0).
// Keep its typed v1 lifecycle; permission decisions belong to the brief policy.
use std::time::Instant;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionNotification, StopReason, TextContent,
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

pub async fn connect(options: &Options, brief: Brief, shared: &Shared) -> MainResult<Outcome> {
    let logging = shared.clone();
    let process = options
        .process(brief.policy.allow_write.is_empty())
        .with_debug(move |line, direction| {
            observe(line, direction, &logging);
        });
    let permissions = shared.clone();
    let repo = options.repo.clone();
    let policy = brief.policy;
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
            *output = Some(drive(&connection, options, brief.text, shared).await);
            Ok(())
        })
        .await?;
    match outcome {
        Some(outcome) => outcome,
        None => Err("ACP connection closed before starting a turn".into()),
    }
}

// Capture streamed state at the wire boundary: a crashing process can end the
// SDK driver before it dispatches notifications already read from stdout.
fn observe(line: &str, direction: LineDirection, shared: &Shared) {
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
    if let Err(error) = update(notification, shared)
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

fn update(notification: SessionNotification, shared: &Shared) -> MainResult<()> {
    let update = serde_json::to_value(notification.update)?;
    let mut journal = events::lock(shared)?;
    if journal.session.as_ref() != Some(&notification.session_id) {
        return Ok(());
    }
    journal.last_update = Instant::now();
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
    configuration::remember(&update, shared)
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
    shared: &Shared,
) -> MainResult<Outcome> {
    let response = new_session(connection, options).await?;
    let session = response.session_id.clone();
    events::lock(shared)?.session = Some(session.clone());
    configuration::apply(
        connection,
        &session,
        serde_json::to_value(response)?,
        options,
        shared,
    )
    .await?;
    let response = connection
        .send_request(PromptRequest::new(
            session,
            vec![ContentBlock::Text(TextContent::new(text))],
        ))
        .block_task()
        .await?;
    let state = match response.stop_reason {
        StopReason::EndTurn => State::Done,
        StopReason::Cancelled => State::Cancelled,
        _ => State::Failed,
    };
    let reason: String = serde_json::from_value(serde_json::to_value(response.stop_reason)?)?;
    events::lock(shared)?.completion_reason = Some(reason.clone());
    Ok(Outcome {
        state,
        stop_reason: Some(reason),
        detail: None,
    })
}

async fn new_session(
    connection: &ConnectionTo<Agent>,
    options: &Options,
) -> MainResult<agent_client_protocol::schema::v1::NewSessionResponse> {
    let initialized = connection
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await?;
    if initialized.protocol_version != ProtocolVersion::V1 {
        return Err("agent did not negotiate ACP v1".into());
    }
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
    shared: &Shared,
) -> MainResult<Outcome> {
    let turn = flow(connection, options, text, shared);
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
        let now = Instant::now();
        if now >= started + options.total {
            return Ok("total deadline exceeded".into());
        }
        if now >= idle {
            return Ok("idle deadline exceeded (no session/update)".into());
        }
        tokio::time::sleep_until(std::cmp::min(idle, started + options.total).into()).await;
    }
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
