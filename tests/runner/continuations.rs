use super::{Fixture, TestResult, permission, run, wait, wire_has};
use std::fs;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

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

#[test]
fn rejection_continues_same_session_to_done_with_last_handover() -> TestResult<()> {
    let _serial = super::process_test_guard();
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

#[test]
fn fourth_rejection_fails_after_exactly_three_continuations() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    assert!(
        !run(&mut fixture.command("continue-limit"))?
            .status
            .success()
    );
    fixture.assert_finished("failed")?;
    assert_eq!(fixture.status()?["stop_reason"], "cancelled");
    assert!(
        fixture.status()?["error"]
            .as_str()
            .unwrap_or_default()
            .contains("3 continuations")
    );
    assert_turns(&fixture, 4)?;
    assert_rejections(&fixture, 4)?;
    let handover = fs::read_to_string(&fixture.handover)?;
    assert!(handover.starts_with("Cancelled turn 4.\n"));
    assert!(!handover.contains("Cancelled turn 3"));
    Ok(())
}

#[test]
fn third_continuation_can_succeed() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    assert!(
        run(&mut fixture.command("continue-three"))?
            .status
            .success()
    );
    fixture.assert_finished("done")?;
    assert_turns(&fixture, 4)?;
    assert_rejections(&fixture, 3)
}

#[test]
fn old_rejection_does_not_continue_a_later_cancellation() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    assert!(
        !run(&mut fixture.command("continue-stale"))?
            .status
            .success()
    );
    fixture.assert_finished("cancelled")?;
    assert_turns(&fixture, 2)?;
    assert_rejections(&fixture, 1)
}

#[test]
fn silent_final_turn_does_not_reuse_previous_turn_text() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    assert!(
        run(&mut fixture.command("continue-empty"))?
            .status
            .success()
    );
    fixture.assert_finished("done")?;
    assert_turns(&fixture, 2)?;
    assert_rejections(&fixture, 1)?;
    assert!(!fs::read_to_string(&fixture.handover)?.contains("Cancelled turn"));
    Ok(())
}

fn assert_cancelled(fixture: &Fixture, state: &str) -> TestResult<()> {
    fixture.assert_finished(state)?;
    let status = fixture.status()?;
    assert_eq!(status["stop_reason"], "cancelled");
    assert!(status["error"].is_string());
    let events = fixture.events()?;
    assert_eq!(permission(&events)?["option_id"], "cancel");
    assert!(wire_has(&events, "to_agent", "session/cancel"));
    assert_turns(fixture, 1)?;
    let heartbeat = fs::read(fixture.repo.join("heartbeat"))?;
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fs::read(fixture.repo.join("heartbeat"))?, heartbeat);
    Ok(())
}

#[test]
fn watchdog_cancellation_after_rejection_is_never_continued() -> TestResult<()> {
    let _serial = super::process_test_guard();
    for scenario in ["reject-idle", "reject-total"] {
        let fixture = Fixture::new()?;
        assert!(
            !run(fixture.command(scenario).args(["--total-limit-secs", "2"]))?
                .status
                .success()
        );
        assert_cancelled(&fixture, "stalled")?;
    }
    Ok(())
}

fn wait_for_rejection(fixture: &Fixture) -> TestResult<()> {
    let started = Instant::now();
    loop {
        if fixture.events_path().is_file()
            && fs::read_to_string(fixture.events_path())?
                .contains("Waiting for runner cancellation")
            && fixture.repo.join("heartbeat").is_file()
        {
            return Ok(());
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn sigint_cancellation_after_rejection_is_never_continued() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    let child = fixture.command("reject-interrupt").spawn()?;
    wait_for_rejection(&fixture)?;
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()?
            .success()
    );
    assert!(!wait(child)?.status.success());
    assert_cancelled(&fixture, "cancelled")
}
