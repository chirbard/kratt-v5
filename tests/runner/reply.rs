use super::{Fixture, TestResult, process_test_guard, run, wire_has};
use std::fs;
use std::process::Command;

fn reply(fixture: &Fixture, text: &str) -> TestResult<Command> {
    let message = fixture._root.path().join("follow-up.md");
    fs::write(&message, text)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_kratt-v5"));
    command
        .arg("reply")
        .arg(fixture.run.join("status.json"))
        .arg(message)
        .args(["--idle-limit-secs", "5", "--total-limit-secs", "8"]);
    Ok(command)
}

fn start(scenario: &str) -> TestResult<Fixture> {
    let fixture = Fixture::new()?;
    let output = run(fixture.command(scenario).args([
        "--idle-limit-secs",
        "5",
        "--model",
        "fake-2",
        "--effort",
        "high",
    ]))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(fixture)
}

#[test]
fn resume_retains_session_configuration_history_usage_and_artifacts() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-resume")?;
    let original = fs::read(&fixture.handover)?;
    let before = fs::read(fixture.events_path())?;
    let output = run(&mut reply(&fixture, "second turn")?)?;
    assert!(
        output.status.success(),
        "{}; status {}",
        String::from_utf8_lossy(&output.stderr),
        fixture.status()?
    );
    assert_reply_status(&fixture)?;
    assert_eq!(fs::read(&fixture.handover)?, original);
    assert!(fs::read(fixture.events_path())?.starts_with(&before));
    let handover = fixture.handover.with_file_name("brief-reply-1.md");
    assert!(fs::read_to_string(handover)?.contains("Synthetic brief"));
    assert!(wire_has(&fixture.events()?, "to_agent", "session/resume"));
    assert_second_reply(&fixture)?;
    Ok(())
}

fn assert_second_reply(fixture: &Fixture) -> TestResult<()> {
    assert!(run(&mut reply(fixture, "third turn")?)?.status.success());
    assert_eq!(fixture.status()?["usage"]["total"], 30);
    assert!(
        fs::read_to_string(fixture.handover.with_file_name("brief-reply-2.md"))?
            .contains("second turn")
    );
    assert!(fixture.data.join("runs/brief/pids.json").is_file());
    assert!(!fixture.data.join("runs/brief/runner.lock").exists());
    Ok(())
}

fn assert_reply_status(fixture: &Fixture) -> TestResult<()> {
    let status = fixture.status()?;
    assert_eq!(status["session_id"], "fake-session");
    assert_eq!(status["model"], "fake-2");
    assert_eq!(status["effort"], "high");
    assert_eq!(status["usage"]["total"], 20);
    assert_eq!(status["last_turn_usage"]["total"], 10);
    assert_eq!(status["turns"][0]["kind"], "run");
    assert_eq!(status["turns"][0]["n"], 0);
    assert_eq!(status["turns"][1]["n"], 1);
    Ok(())
}

#[test]
fn load_logs_replay_without_adding_it_to_the_handover() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-load")?;
    assert!(run(&mut reply(&fixture, "follow up")?)?.status.success());
    assert!(wire_has(&fixture.events()?, "to_agent", "session/load"));
    assert!(fs::read_to_string(fixture.events_path())?.contains("REPLAY MUST"));
    let handover = fs::read_to_string(fixture.handover.with_file_name("brief-reply-1.md"))?;
    assert!(!handover.contains("REPLAY MUST"));
    assert!(handover.contains("Synthetic brief"));
    Ok(())
}

#[test]
fn unavailable_reopen_preserves_status_except_error() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-neither")?;
    let mut original = fixture.status()?;
    let output = run(&mut reply(&fixture, "follow up")?)?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("agent can't reopen sessions"));
    original["error"] = serde_json::json!("agent can't reopen sessions");
    assert_eq!(fixture.status()?, original);
    Ok(())
}

#[test]
fn stored_policy_and_explicit_override_are_audited() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-policy")?;
    assert!(
        run(&mut reply(
            &fixture,
            "---\ntitle: Only metadata\n---\nfollow up"
        )?)?
        .status
        .success()
    );
    let first = fs::read_to_string(fixture.handover.with_file_name("brief-reply-1.md"))?;
    assert!(first.contains("'no'"));
    assert!(
        run(&mut reply(
            &fixture,
            "---\r\npolicy:\r\n  allow_commands: ['git push']\r\n---\r\nallow"
        )?)?
        .status
        .success()
    );
    let second = fs::read_to_string(fixture.handover.with_file_name("brief-reply-2.md"))?;
    assert!(second.contains("'yes'"));
    assert_eq!(fixture.status()?["permission_decisions"], 3);
    assert!(fs::read_to_string(fixture.events_path())?.contains("reply_policy"));
    Ok(())
}

#[test]
fn running_status_and_configuration_flags_are_refused_without_mutation() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-resume")?;
    let mut command = reply(&fixture, "follow up")?;
    command.args(["--model", "fake-1"]);
    assert!(!run(&mut command)?.status.success());
    let mut status = fixture.status()?;
    status["state"] = serde_json::json!("running");
    let path = fixture.run.join("status.json");
    fs::write(&path, serde_json::to_vec(&status)?)?;
    let before = fs::read(&path)?;
    assert!(!run(&mut reply(&fixture, "follow up")?)?.status.success());
    assert_eq!(fs::read(path)?, before);
    Ok(())
}

#[test]
fn reply_watchdog_cancels_and_stops_descendants() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-stall")?;
    let mut command = reply(&fixture, "stall on reply")?;
    command.args(["--idle-limit-secs", "1"]);
    assert!(!run(&mut command)?.status.success());
    let status = fixture.status()?;
    assert_eq!(status["state"], "stalled");
    assert!(
        status["error"]
            .as_str()
            .ok_or("missing watchdog detail")?
            .contains("idle deadline")
    );
    assert_eq!(status["turns"][1]["n"], 1);
    assert!(wire_has(&fixture.events()?, "to_agent", "session/cancel"));
    let heartbeat = fs::read(fixture.repo.join("heartbeat"))?;
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(fs::read(fixture.repo.join("heartbeat"))?, heartbeat);
    Ok(())
}

#[test]
fn reply_respects_both_locks_without_mutating_artifacts() -> TestResult<()> {
    let _serial = process_test_guard();
    let fixture = start("reply-resume")?;
    let before = fs::read(fixture.run.join("status.json"))?;
    let events = fs::read(fixture.events_path())?;
    for path in [
        fixture.run.join("runner.lock"),
        fixture.data.join("runs/brief/runner.lock"),
    ] {
        fs::write(&path, "owned")?;
        assert!(!run(&mut reply(&fixture, "follow up")?)?.status.success());
        assert_eq!(fs::read(fixture.run.join("status.json"))?, before);
        assert_eq!(fs::read(fixture.events_path())?, events);
        fs::remove_file(path)?;
    }
    Ok(())
}
