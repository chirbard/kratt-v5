use super::{Fixture, TestResult, run, wire_has};
use serde_json::Value;
use std::fs;

fn mode_requests(events: &[Value]) -> Vec<String> {
    let mut requested = Vec::new();
    for event in events {
        let message = &event["message"];
        if event["direction"] == "to_agent"
            && message["method"] == "session/set_config_option"
            && message["params"]["configId"] == "mode"
            && let Some(value) = message["params"]["value"].as_str()
        {
            requested.push(value.into());
        }
    }
    requested
}

fn assert_no_prompt(fixture: &Fixture, error: &str) -> TestResult<()> {
    fixture.assert_finished("failed")?;
    assert!(
        fixture.status()?["error"]
            .as_str()
            .unwrap_or_default()
            .contains(error)
    );
    let events = fixture.events()?;
    assert!(!wire_has(&events, "to_agent", "session/prompt"));
    for mode in mode_requests(&events) {
        assert!(!mode.ends_with("full-access"));
    }
    assert!(fs::read_to_string(&fixture.handover)?.contains(error));
    Ok(())
}

fn missing_mode_option_is_recorded_and_tolerated() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(
        run(fixture.command("no-mode").args(["--mode", "read-only"]))?
            .status
            .success()
    );
    fixture.assert_finished("done")?;
    assert!(fixture.status()?["mode"].is_null());
    assert_eq!(fixture.status()?["mode_supported"], false);
    let events = fixture.events()?;
    assert!(mode_requests(&events).is_empty());
    assert!(wire_has(&events, "to_agent", "session/prompt"));
    for event in events {
        if event["type"] == "configuration" && event["option"] == "mode" {
            assert_eq!(event["supported"], false);
            assert_eq!(event["requested"], "read-only");
            return Ok(());
        }
    }
    Err("missing audit for absent mode option".into())
}

pub(super) fn configuration_errors_stop_before_prompt_and_missing_mode_continues() -> TestResult<()>
{
    // Alias/mode matrices are unit tests. These cases retain the transport guards.
    for (scenario, agent, mode, error) in [
        (
            "stop-end_turn",
            "codex",
            "agent",
            "mode \"agent\" is forbidden",
        ),
        (
            "claude",
            "claude",
            "bypassPermissions",
            "lets the agent approve its own actions",
        ),
        ("unsafe-default", "codex", "read-only", "full-access mode"),
        (
            "ignore-mode",
            "codex",
            "read-only",
            "did not apply requested mode",
        ),
        (
            "stop-end_turn",
            "codex",
            "unknown",
            "did not advertise mode value",
        ),
    ] {
        assert_configuration_failure(scenario, agent, mode, error)?;
    }
    missing_mode_option_is_recorded_and_tolerated()
}

fn assert_configuration_failure(
    scenario: &str,
    agent: &str,
    mode: &str,
    error: &str,
) -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(
        !run(fixture
            .command(scenario)
            .args(["--agent", agent, "--mode", mode]))?
        .status
        .success()
    );
    if agent == "claude" {
        assert_claude_not_started(&fixture, mode, error)?;
    } else {
        assert_no_prompt(&fixture, error)?;
        if mode != "agent" {
            assert_eq!(fixture.status()?["session_id"], "fake-session");
        }
    }
    Ok(())
}

fn assert_claude_not_started(fixture: &Fixture, mode: &str, error: &str) -> TestResult<()> {
    let status = fixture.status()?;
    assert_eq!(status["state"], "failed");
    assert_eq!(status["agent"], "claude");
    assert!(status["error"].as_str().unwrap_or_default().contains(mode));
    assert!(fixture.events()?.is_empty());
    assert!(fs::read_to_string(&fixture.handover)?.contains(error));
    fixture.assert_artifacts(&status)
}
