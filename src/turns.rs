use agent_client_protocol::schema::v1::{
    ContentBlock, PromptRequest, SessionId, StopReason, TextContent,
};
use agent_client_protocol::{Agent, ConnectionTo};
use serde_json::json;

use crate::MainResult;
use crate::client::Outcome;
use crate::events::{self, Shared};
use crate::status::State;

pub async fn run(
    connection: &ConnectionTo<Agent>,
    session: SessionId,
    mut text: String,
    shared: &Shared,
) -> MainResult<Outcome> {
    let mut continued = 0;
    loop {
        let first_decision = begin_turn(shared)?;
        let response = connection
            .send_request(PromptRequest::new(
                session.clone(),
                vec![ContentBlock::Text(TextContent::new(text))],
            ))
            .block_task()
            .await?;
        let outcome = completed(response.stop_reason, shared)?;
        let Some(next) = continuation(shared, first_decision, continued, outcome.state)? else {
            return Ok(outcome);
        };
        text = next;
        continued += 1;
    }
}

fn begin_turn(shared: &Shared) -> MainResult<usize> {
    let mut journal = events::lock(shared)?;
    journal.text.clear();
    journal.message_open = false;
    journal.completion_reason = None;
    Ok(journal.decisions.len())
}

fn completed(reason: StopReason, shared: &Shared) -> MainResult<Outcome> {
    let state = stop_state(reason);
    let reason: String = serde_json::from_value(serde_json::to_value(reason)?)?;
    events::lock(shared)?.completion_reason = Some(reason.clone());
    Ok(Outcome {
        state,
        stop_reason: Some(reason),
        detail: None,
    })
}

fn stop_state(reason: StopReason) -> State {
    match reason {
        StopReason::EndTurn => State::Done,
        StopReason::Cancelled => State::Cancelled,
        _ => State::Failed,
    }
}

fn continuation(
    shared: &Shared,
    first: usize,
    continued: usize,
    state: State,
) -> MainResult<Option<String>> {
    let mut journal = events::lock(shared)?;
    let next = continuation_text(
        state,
        &journal.decisions[first..],
        journal.cancelling || journal.termination.is_some(),
        continued,
    )?;
    if next.is_some() {
        journal.record(json!({"type":"continuation", "attempt":continued + 1}));
        journal.check()?;
    }
    Ok(next)
}

fn continuation_text(
    state: State,
    decisions: &[crate::policy::Decision],
    interrupted: bool,
    continued: usize,
) -> MainResult<Option<String>> {
    if interrupted || state != State::Cancelled {
        return Ok(None);
    }
    let mut refused = String::new();
    for decision in decisions {
        if !decision.allowed && decision.option_id.is_some() {
            refused.push_str(&format!(
                "\nRefused action: {}\nRule: {}\n",
                decision.tool_call, decision.rule
            ));
        }
    }
    if refused.is_empty() {
        return Ok(None);
    }
    if continued >= 3 {
        return Err("policy rejection continuation limit exhausted (3 continuations)".into());
    }
    let text = format!(
        "The runner rejected the following action(s) under this run's policy.\n\
         {refused}\nContinue without it; list what you skipped in your report."
    );
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::{begin_turn, completed, continuation_text, stop_state};
    use crate::{MainResult, events, policy::Decision, status::State};
    use agent_client_protocol::schema::v1::StopReason;
    use serde_json::json;
    use std::time::Instant;

    fn rejection() -> Decision {
        Decision {
            allowed: false,
            rule: "default: reject unmatched or insufficiently described action".into(),
            tool_call: json!({"rawInput":{"command":"cargo clippy --all-targets -- -D warnings"}}),
            option_id: Some("cancel".into()),
        }
    }

    #[test]
    fn all_v1_stop_reasons_require_the_prompt_response() {
        for (reason, expected) in [
            (StopReason::EndTurn, State::Done),
            (StopReason::MaxTokens, State::Failed),
            (StopReason::MaxTurnRequests, State::Failed),
            (StopReason::Refusal, State::Failed),
            (StopReason::Cancelled, State::Cancelled),
        ] {
            assert_eq!(stop_state(reason), expected);
        }
    }

    #[test]
    fn exactly_three_continuations_include_action_rule_and_instruction() -> MainResult<()> {
        for continued in 0..3 {
            let text = continuation_text(State::Cancelled, &[rejection()], false, continued)?
                .ok_or("missing continuation")?;
            assert!(text.contains("cargo clippy --all-targets -- -D warnings"));
            assert!(text.contains("default: reject unmatched or insufficiently described action"));
            assert!(text.contains("Continue without it; list what you skipped in your report"));
        }
        let error = continuation_text(State::Cancelled, &[rejection()], false, 3);
        assert!(error.is_err());
        assert!(
            error
                .err()
                .ok_or("missing error")?
                .to_string()
                .contains("3 continuations")
        );
        Ok(())
    }

    #[test]
    fn cancellation_from_runner_never_continues_even_after_rejection() -> MainResult<()> {
        // SIGINT, idle and total expiry all supply the same interrupted flag.
        for continued in 0..4 {
            assert!(
                continuation_text(State::Cancelled, &[rejection()], true, continued)?.is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn stale_unselected_and_allowed_decisions_do_not_continue() -> MainResult<()> {
        assert!(continuation_text(State::Cancelled, &[], false, 0)?.is_none());
        let mut decision = rejection();
        decision.allowed = true;
        assert!(continuation_text(State::Cancelled, &[decision], false, 0)?.is_none());
        let mut decision = rejection();
        decision.option_id = None;
        assert!(continuation_text(State::Cancelled, &[decision], false, 0)?.is_none());
        Ok(())
    }

    #[test]
    fn begin_turn_clears_previous_text_including_a_silent_final_turn() -> MainResult<()> {
        let shared = events::Journal::memory(Instant::now());
        {
            let mut journal = events::lock(&shared)?;
            journal.text = "Cancelled turn 1".into();
            journal.message_open = true;
            journal.completion_reason = Some("cancelled".into());
            journal.decisions.push(rejection());
        }
        assert_eq!(begin_turn(&shared)?, 1);
        let outcome = completed(StopReason::EndTurn, &shared)?;
        assert_eq!(outcome.state, State::Done);
        let journal = events::lock(&shared)?;
        assert!(journal.text.is_empty());
        assert!(!journal.message_open);
        assert_eq!(journal.completion_reason.as_deref(), Some("end_turn"));
        assert_eq!(journal.decisions.len(), 1);
        Ok(())
    }
}

#[cfg(test)]
mod continuation_window_tests {
    use crate::{MainResult, events, policy::Decision, status::State};
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn only_current_turn_rejections_continue_and_done_ignores_exhausted_budget() -> MainResult<()> {
        let shared = events::Journal::memory(Instant::now());
        events::lock(&shared)?.decisions.push(Decision {
            allowed: false,
            rule: "refused".into(),
            tool_call: json!({"command":"git push"}),
            option_id: Some("cancel".into()),
        });
        assert!(super::continuation(&shared, 1, 1, State::Cancelled)?.is_none());
        assert!(super::continuation(&shared, 0, 0, State::Cancelled)?.is_some());
        for state in [State::Done, State::Failed, State::Stalled] {
            assert!(super::continuation(&shared, 0, 3, state)?.is_none());
        }
        events::lock(&shared)?.cancelling = true;
        assert!(super::continuation(&shared, 0, 0, State::Cancelled)?.is_none());
        {
            let mut journal = events::lock(&shared)?;
            journal.cancelling = false;
            journal.termination = Some((State::Stalled, "total deadline".into()));
        }
        assert!(super::continuation(&shared, 0, 0, State::Cancelled)?.is_none());
        Ok(())
    }
}
