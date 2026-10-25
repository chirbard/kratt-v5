use super::{Fixture, TestResult, run};
use std::fs;

fn assert_turns(fixture: &Fixture, count: usize) -> TestResult<()> {
    let mut prompts = 0;
    let mut sessions = 0;
    for event in fixture.events()? {
        if event["direction"] != "to_agent" {
            continue;
        }
        let message = &event["message"];
        if message["method"] == "session/prompt" {
            assert_eq!(message["params"]["sessionId"], "fake-session");
            prompts += 1;
        }
        if message["method"] == "session/new" {
            sessions += 1;
        }
    }
    assert_eq!(prompts, count);
    assert_eq!(sessions, 1);
    Ok(())
}

fn assert_rejections(fixture: &Fixture, count: usize) -> TestResult<()> {
    assert_eq!(fixture.status()?["diff_stat"]["after"]["stat"], "");
    assert_eq!(fixture.status()?["permission_decisions"], count);
    let mut rejections = 0;
    for event in fixture.events()? {
        if event["type"] == "permission" {
            assert_eq!(event["decision"]["allowed"], false);
            assert_eq!(event["decision"]["option_id"], "cancel");
            rejections += 1;
        }
    }
    assert_eq!(rejections, count);
    assert_rejected_handover(fixture, count)
}

fn assert_rejected_handover(fixture: &Fixture, count: usize) -> TestResult<()> {
    let handover = fs::read_to_string(&fixture.handover)?;
    assert!(handover.contains("## Rejected permissions"));
    assert_eq!(
        handover
            .matches("cargo clippy --all-targets -- -D warnings")
            .count(),
        count
    );
    assert!(handover.contains("default: reject unmatched or insufficiently described action"));
    Ok(())
}

pub(super) fn rejection_continues_same_session_to_done_with_last_handover() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(run(&mut fixture.command("continue-once"))?.status.success());
    fixture.assert_finished("done")?;
    assert_eq!(fixture.status()?["stop_reason"], "end_turn");
    assert_turns(&fixture, 2)?;
    assert_eq!(fixture.status()?["usage"]["total"], 20);
    assert_eq!(fixture.status()?["usage"]["cached_read"], 2);
    assert_eq!(fixture.status()?["quota"]["left"], 6);
    assert_rejections(&fixture, 1)?;
    let handover = fs::read_to_string(&fixture.handover)?;
    assert!(handover.starts_with("Last turn handover.\n"));
    assert!(!handover.contains("Cancelled turn"));
    assert!(!handover.contains("Private reasoning"));
    Ok(())
}
