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
        if outcome.state != State::Cancelled {
            return Ok(outcome);
        }
        let Some(next) = continuation(shared, first_decision, continued)? else {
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
    let state = match reason {
        StopReason::EndTurn => State::Done,
        StopReason::Cancelled => State::Cancelled,
        _ => State::Failed,
    };
    let reason: String = serde_json::from_value(serde_json::to_value(reason)?)?;
    events::lock(shared)?.completion_reason = Some(reason.clone());
    Ok(Outcome {
        state,
        stop_reason: Some(reason),
        detail: None,
    })
}

fn continuation(shared: &Shared, first: usize, continued: usize) -> MainResult<Option<String>> {
    let mut journal = events::lock(shared)?;
    if journal.cancelling || journal.termination.is_some() {
        return Ok(None);
    }
    let mut refused = String::new();
    for decision in &journal.decisions[first..] {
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
    journal.record(json!({"type":"continuation", "attempt":continued + 1}));
    journal.check()?;
    Ok(Some(text))
}
