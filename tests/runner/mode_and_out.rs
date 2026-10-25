use super::{Fixture, TestResult, run, wire_has};
use serde_json::{Value, json};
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

fn write_policy(fixture: &Fixture, policy: &str) -> TestResult<()> {
    fs::write(
        &fixture.brief,
        format!("---\npolicy:\n{policy}---\nSurvey.\n"),
    )?;
    Ok(())
}

fn assert_mode(fixture: &Fixture, expected: &str, requested: bool) -> TestResult<()> {
    fixture.assert_finished("done")?;
    let status = fixture.status()?;
    assert_eq!(status["mode"], expected);
    assert_eq!(status["mode_supported"], true);
    assert_eq!(status["session_id"], "fake-session");
    assert_eq!(status["repo"], json!(fixture.repo.canonicalize()?));
    let expected_requests: Vec<String> = if requested {
        vec![expected.into()]
    } else {
        vec![]
    };
    assert_eq!(mode_requests(&fixture.events()?), expected_requests);
    Ok(())
}

#[test]
fn policy_selects_mode_and_preserves_the_adapter_default() -> TestResult<()> {
    let _serial = super::process_test_guard();
    for (policy, expected, requested) in [
        ("", "workspace-write", false),
        ("  allow_write: []\n", "read-only", true),
        (
            "  allow_commands: ['git commit']\n",
            "workspace-write",
            true,
        ),
        ("  allow_network: true\n", "workspace-write", true),
        (
            "  allow_write: []\n  allow_commands: ['git commit']\n",
            "workspace-write",
            true,
        ),
        (
            "  allow_write: []\n  allow_network: true\n",
            "workspace-write",
            true,
        ),
    ] {
        let fixture = Fixture::new()?;
        if policy.is_empty() {
            fs::write(&fixture.brief, "Survey.\n")?;
        } else {
            write_policy(&fixture, policy)?;
        }
        assert!(run(&mut fixture.command("stop-end_turn"))?.status.success());
        assert_mode(&fixture, expected, requested)?;
    }
    Ok(())
}

#[test]
fn policy_override_then_cli_override_win() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    write_policy(
        &fixture,
        "  allow_network: true\n  agent_mode: workspace-write\n",
    )?;
    assert!(run(&mut fixture.command("stop-end_turn"))?.status.success());
    assert_mode(&fixture, "workspace-write", true)?;
    assert_eq!(fixture.status()?["policy"]["agent_mode"], "workspace-write");
    assert!(
        run(fixture
            .command("stop-end_turn")
            .args(["--mode", "read-only"]))?
        .status
        .success()
    );
    assert_mode(&fixture, "read-only", true)?;
    assert_eq!(
        fixture.status()?["policy"],
        json!({
            "allow_commands": [], "allow_write": ["."],
            "allow_network": true, "agent_mode": "read-only"
        })
    );
    Ok(())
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

#[test]
fn full_access_overrides_fail_even_without_an_advertised_option() -> TestResult<()> {
    let _serial = super::process_test_guard();
    for scenario in ["stop-end_turn", "no-mode"] {
        for mode in ["agent-full-access", "other-full-access", "full-access"] {
            let fixture = Fixture::new()?;
            write_policy(&fixture, &format!("  agent_mode: {mode}\n"))?;
            assert!(!run(&mut fixture.command(scenario))?.status.success());
            assert_no_prompt(&fixture, "full-access mode")?;
            fs::write(&fixture.brief, "Survey.\n")?;
            assert!(
                !run(fixture.command(scenario).args(["--mode", mode]))?
                    .status
                    .success()
            );
            assert_no_prompt(&fixture, "full-access mode")?;
        }
    }
    Ok(())
}

#[test]
fn agent_cli_mode_is_refused_before_prompt() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    assert!(
        !run(fixture.command("stop-end_turn").args(["--mode", "agent"]))?
            .status
            .success()
    );
    assert_no_prompt(&fixture, "mode \"agent\" is forbidden")?;
    Ok(())
}

#[test]
fn unsafe_defaults_and_unapplied_or_unsupported_modes_fail() -> TestResult<()> {
    let _serial = super::process_test_guard();
    for (scenario, mode, error) in [
        ("unsafe-default", "read-only", "full-access mode"),
        ("ignore-mode", "read-only", "did not apply requested mode"),
        ("stop-end_turn", "unknown", "did not advertise mode value"),
    ] {
        let fixture = Fixture::new()?;
        assert!(
            !run(fixture.command(scenario).args(["--mode", mode]))?
                .status
                .success()
        );
        assert_no_prompt(&fixture, error)?;
        assert_eq!(fixture.status()?["session_id"], "fake-session");
    }
    Ok(())
}

#[test]
fn missing_mode_option_is_recorded_and_tolerated() -> TestResult<()> {
    let _serial = super::process_test_guard();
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

#[test]
fn out_moves_artifacts_and_leaves_events_in_the_data_directory() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let mut fixture = Fixture::new()?;
    let original_run = fixture.run.clone();
    let original_handover = fixture.handover.clone();
    let out = fixture._root.path().join("custom/artifacts");
    fixture.run = out.join("runs/brief");
    fixture.handover = out.join("handovers/brief.md");
    let mut command = fixture.command("stop-end_turn");
    command
        .current_dir(fixture._root.path())
        .args(["--out", "custom/artifacts"]);
    assert!(run(&mut command)?.status.success());
    fixture.assert_finished("done")?;
    assert!(!original_run.exists());
    assert!(!original_handover.exists());
    assert!(!fixture.run.join("events.jsonl").exists());
    assert_eq!(
        fs::read_to_string(&fixture.handover)?,
        "Final handover.\n\n"
    );
    Ok(())
}

#[test]
fn claude_policies_select_manual_mode() -> TestResult<()> {
    let _serial = super::process_test_guard();
    for policy in [
        "  allow_write: []\n",
        "  allow_commands: ['git commit']\n  allow_network: true\n",
    ] {
        let fixture = Fixture::new()?;
        write_policy(&fixture, policy)?;
        assert!(
            run(fixture.command("claude").args(["--agent", "claude"]))?
                .status
                .success()
        );
        let status = fixture.status()?;
        assert_eq!(status["state"], "done");
        assert_eq!(status["agent"], "claude");
        assert_eq!(status["mode"], "default");
        assert_eq!(mode_requests(&fixture.events()?), ["default"]);
        fixture.assert_artifacts(&status)?;
        assert_eq!(
            fs::read_to_string(&fixture.handover)?,
            "Final handover.\n\n"
        );
    }
    Ok(())
}

#[test]
fn claude_forbidden_overrides_fail_before_starting_adapter() -> TestResult<()> {
    let _serial = super::process_test_guard();
    for mode in ["auto", "bypassPermissions", "acceptEdits"] {
        for cli_override in [false, true] {
            let fixture = Fixture::new()?;
            write_policy(&fixture, &format!("  agent_mode: {mode}\n"))?;
            let mut command = fixture.command("claude");
            command.args(["--agent", "claude"]);
            if cli_override {
                fs::write(&fixture.brief, "Survey.\n")?;
                command.args(["--mode", mode]);
            }
            assert!(!run(&mut command)?.status.success());
            assert_claude_refused(&fixture, mode)?;
        }
    }
    Ok(())
}

#[test]
fn claude_policy_and_cli_overrides_keep_their_precedence() -> TestResult<()> {
    let _serial = super::process_test_guard();
    let fixture = Fixture::new()?;
    write_policy(&fixture, "  agent_mode: plan\n")?;
    for (arguments, expected) in [
        (vec!["--agent", "claude"], "plan"),
        (vec!["--agent", "claude", "--mode", "default"], "default"),
    ] {
        assert!(
            run(fixture.command("claude").args(arguments))?
                .status
                .success()
        );
        assert_eq!(fixture.status()?["state"], "done");
        assert_eq!(fixture.status()?["mode"], expected);
        assert_eq!(mode_requests(&fixture.events()?), [expected]);
    }
    Ok(())
}

fn assert_claude_refused(fixture: &Fixture, mode: &str) -> TestResult<()> {
    let status = fixture.status()?;
    assert_eq!(status["state"], "failed");
    let error = status["error"].as_str().ok_or("missing error")?;
    assert!(error.contains(mode));
    assert!(error.contains("lets the agent approve its own actions"));
    assert!(!wire_has(&fixture.events()?, "to_agent", "initialize"));
    assert!(fs::read_to_string(&fixture.handover)?.contains(error));
    fixture.assert_artifacts(&status)
}
