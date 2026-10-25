use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

type TestResult<Output> = Result<Output, Box<dyn std::error::Error + Send + Sync>>;

#[path = "runner/mode_and_out.rs"]
mod mode_and_out;

#[path = "runner/continuations.rs"]
mod continuations;

struct Fixture {
    _root: TempDir,
    repo: PathBuf,
    brief: PathBuf,
    run: PathBuf,
    handover: PathBuf,
    data: PathBuf,
}

impl Fixture {
    fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        let vault = root.path().join("vault");
        fs::create_dir_all(&repo)?;
        fs::create_dir_all(&vault)?;
        git(&repo, &["init", "-q"])?;
        fs::write(repo.join("tracked.txt"), "Original.\n")?;
        git(&repo, &["add", "tracked.txt"])?;
        git(
            &repo,
            &[
                "-c",
                "user.name=Fake",
                "-c",
                "user.email=fake@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        )?;
        let brief = vault.join("brief.md");
        fs::write(
            &brief,
            "---\npolicy:\n  allow_commands: ['git commit']\n  allow_write: []\n---\n# Synthetic brief\n",
        )?;
        Ok(Self {
            repo,
            brief,
            run: vault.join("runs/brief"),
            handover: vault.join("handovers/brief.md"),
            data: root.path().join("data"),
            _root: root,
        })
    }

    fn command(&self, scenario: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kratt-v5"));
        command
            .arg("run")
            .arg(&self.brief)
            .arg("--repo")
            .arg(&self.repo)
            .arg("--data-dir")
            .arg(&self.data)
            .args([
                "--total-limit-secs",
                "8",
                "--idle-limit-secs",
                "1",
                "--cancel-grace-secs",
                "1",
            ])
            .args(["--adapter", "python3", "--adapter-arg"])
            .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake_agent.py"))
            .args(["--adapter-arg", scenario, "--adapter-arg"])
            .arg(self.run.join("status.json"));
        command
    }

    fn status(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&fs::read(
            self.run.join("status.json"),
        )?)?)
    }

    fn events(&self) -> TestResult<Vec<Value>> {
        let mut events = Vec::new();
        for line in fs::read_to_string(self.events_path())?.lines() {
            events.push(serde_json::from_str(line)?);
        }
        Ok(events)
    }

    fn events_path(&self) -> PathBuf {
        self.data.join("runs/brief/events.jsonl")
    }

    fn assert_finished(&self, state: &str) -> TestResult<()> {
        let status = self.status()?;
        assert_eq!(status["state"], state, "{status}");
        assert!(status["started"].is_number());
        assert!(status["ended"].is_number());
        assert_eq!(status["agent"], "codex");
        assert_eq!(status["adapter_version"], "override (unverified)");
        self.assert_artifacts(&status)
    }

    fn assert_artifacts(&self, status: &Value) -> TestResult<()> {
        let Some(recorded) = status["events_path"].as_str() else {
            return Err("events_path must be a string".into());
        };
        assert_eq!(
            PathBuf::from(recorded).canonicalize()?,
            self.events_path().canonicalize()?
        );
        assert!(status["diff_stat"]["before"]["head"].is_string());
        assert!(status["diff_stat"]["after"].is_object());
        assert!(self.handover.is_file());
        assert!(!self.run.join("runner.lock").exists());
        Ok(())
    }

    fn assert_allowed_output(&self) -> TestResult<()> {
        assert_allowed_status(&self.status()?);
        let events = self.events()?;
        assert_allowed_wire(&events);
        assert_allowed_permission(&events)?;
        assert_eq!(fs::read_to_string(&self.handover)?, "Final handover.\n\n");
        assert!(fs::read_to_string(self.events_path())?.contains("wire-sentinel"));
        Ok(())
    }
}

fn git(repo: &std::path::Path, arguments: &[&str]) -> TestResult<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn wait(mut child: Child) -> TestResult<Output> {
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(child.wait_with_output()?);
        }
        if started.elapsed() > Duration::from_secs(12) {
            child.kill()?;
            return Err("runner exceeded test's independent 12-second deadline".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn run(command: &mut Command) -> TestResult<Output> {
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    wait(command.spawn()?)
}

fn wire_has(events: &[Value], direction: &str, method: &str) -> bool {
    for event in events {
        if event["direction"] == direction && event["message"]["method"] == method {
            return true;
        }
    }
    false
}

fn permission(events: &[Value]) -> TestResult<&Value> {
    for event in events {
        if event["type"] == "permission" {
            return Ok(&event["decision"]);
        }
    }
    Err("missing permission audit".into())
}

#[test]
fn allowed_turn_records_wire_policy_config_and_diff() -> TestResult<()> {
    let fixture = Fixture::new()?;
    let output = run(fixture
        .command("allow")
        .args(["--effort", "high", "--model", "fake-2"]))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fixture.assert_finished("done")?;
    fixture.assert_allowed_output()
}

fn assert_allowed_status(status: &Value) {
    assert_eq!(status["stop_reason"], "end_turn");
    assert_eq!(status["model"], "fake-2");
    assert_eq!(status["effort"], "high");
    assert_eq!(status["permission_decisions"], 1);
    assert!(
        status["diff_stat"]["after"]["stat"]
            .as_str()
            .unwrap_or_default()
            .contains("tracked.txt")
    );
}

fn assert_allowed_wire(events: &[Value]) {
    for method in [
        "initialize",
        "session/new",
        "session/prompt",
        "session/set_config_option",
    ] {
        assert!(wire_has(events, "to_agent", method), "{method}");
    }
    assert!(wire_has(events, "from_agent", "session/update"));
    assert!(wire_has(events, "from_agent", "session/request_permission"));
}

fn assert_allowed_permission(events: &[Value]) -> TestResult<()> {
    assert_eq!(permission(events)?["allowed"], true);
    assert_eq!(permission(events)?["option_id"], "yes-once");
    assert_eq!(
        permission(events)?["rule"],
        "policy.allow_commands: git commit"
    );
    Ok(())
}

#[test]
fn rejected_turn_is_visible_in_handover_and_audit() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(run(&mut fixture.command("reject"))?.status.success());
    fixture.assert_finished("done")?;
    let events = fixture.events()?;
    assert_eq!(permission(&events)?["allowed"], false);
    assert_eq!(permission(&events)?["option_id"], "no-once");
    let handover = fs::read_to_string(&fixture.handover)?;
    assert!(handover.contains("## Rejected permissions"));
    assert!(handover.contains("git push"));
    assert!(!handover.contains("Intermediate commentary"));
    assert!(!handover.contains("Private reasoning"));
    assert_eq!(fixture.status()?["diff_stat"]["after"]["stat"], "");
    Ok(())
}

#[test]
fn watchdog_cancels_and_kills_descendants() -> TestResult<()> {
    let fixture = Fixture::new()?;
    let started = Instant::now();
    assert!(!run(&mut fixture.command("stall"))?.status.success());
    assert!(started.elapsed() < Duration::from_secs(5));
    fixture.assert_finished("stalled")?;
    assert!(wire_has(&fixture.events()?, "to_agent", "session/cancel"));
    assert!(
        fixture.status()?["error"]
            .as_str()
            .unwrap_or_default()
            .contains("idle deadline")
    );
    assert!(fs::read_to_string(&fixture.handover)?.contains("Partial answer before stall"));
    let heartbeat = fs::read(fixture.repo.join("heartbeat"))?;
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fs::read(fixture.repo.join("heartbeat"))?, heartbeat);
    Ok(())
}

#[test]
fn crash_mid_turn_is_failed_with_partial_handover() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(!run(&mut fixture.command("crash"))?.status.success());
    fixture.assert_finished("failed")?;
    assert!(fixture.status()?["error"].is_string());
    assert!(fs::read_to_string(&fixture.handover)?.contains("Partial answer before crash"));
    assert!(wire_has(&fixture.events()?, "from_agent", "session/update"));
    Ok(())
}

#[test]
fn total_limit_wins_despite_continuing_updates() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(
        !run(fixture.command("total").args(["--total-limit-secs", "2"]))?
            .status
            .success()
    );
    fixture.assert_finished("stalled")?;
    assert!(
        fixture.status()?["error"]
            .as_str()
            .unwrap_or_default()
            .contains("total deadline")
    );
    assert!(wire_has(&fixture.events()?, "to_agent", "session/cancel"));
    Ok(())
}

#[test]
fn persistent_options_are_never_selected() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(run(&mut fixture.command("no-once"))?.status.success());
    let events = fixture.events()?;
    assert_eq!(permission(&events)?["allowed"], false);
    assert!(permission(&events)?["option_id"].is_null());
    assert!(fs::read_to_string(&fixture.handover)?.contains("required once option not offered"));
    Ok(())
}

#[test]
fn prompt_response_determines_all_v1_stop_reasons() -> TestResult<()> {
    for (reason, state) in [
        ("end_turn", "done"),
        ("max_tokens", "failed"),
        ("max_turn_requests", "failed"),
        ("refusal", "failed"),
        ("cancelled", "cancelled"),
    ] {
        let fixture = Fixture::new()?;
        let output = run(&mut fixture.command(&format!("stop-{reason}")))?;
        assert_eq!(output.status.success(), state == "done");
        fixture.assert_finished(state)?;
        assert_eq!(fixture.status()?["stop_reason"], reason);
    }
    Ok(())
}

#[test]
fn final_text_does_not_finish_turn_and_post_turn_hang_is_bounded() -> TestResult<()> {
    let fixture = Fixture::new()?;
    let started = Instant::now();
    assert!(run(&mut fixture.command("delay"))?.status.success());
    assert!(started.elapsed() >= Duration::from_millis(400));
    assert!(run(&mut fixture.command("after-output"))?.status.success());
    fixture.assert_finished("done")?;
    Ok(())
}

#[test]
fn initialization_is_bounded_and_v2_is_rejected() -> TestResult<()> {
    for (scenario, state) in [("setup-stall", "stalled"), ("v2", "failed")] {
        let fixture = Fixture::new()?;
        assert!(!run(&mut fixture.command(scenario))?.status.success());
        fixture.assert_finished(state)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn sigint_cancels_the_active_turn() -> TestResult<()> {
    let fixture = Fixture::new()?;
    let child = fixture.command("interrupt").spawn()?;
    let started = Instant::now();
    loop {
        if fixture.events_path().is_file()
            && fs::read_to_string(fixture.events_path())?.contains("Partial answer before stall")
        {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()?
            .success()
    );
    assert!(!wait(child)?.status.success());
    fixture.assert_finished("cancelled")?;
    assert!(wire_has(&fixture.events()?, "to_agent", "session/cancel"));
    Ok(())
}

#[test]
fn help_lists_modes_and_flags() -> TestResult<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_kratt-v5"))
        .arg("--help")
        .output()?;
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout)?;
    for flag in [
        "run",
        "--agent",
        "--repo",
        "--effort",
        "--data-dir",
        "--mode",
        "--out",
        "--idle-limit-secs",
        "--total-limit-secs",
    ] {
        assert!(help.contains(flag), "{flag}");
    }
    Ok(())
}

#[test]
fn events_stay_outside_the_vault() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(run(&mut fixture.command("stop-end_turn"))?.status.success());
    fixture.assert_finished("done")?;
    let Some(vault) = fixture.brief.parent() else {
        return Err("fixture brief has no vault directory".into());
    };
    assert!(
        !fixture
            .events_path()
            .canonicalize()?
            .starts_with(vault.canonicalize()?)
    );
    assert!(!fixture.run.join("events.jsonl").exists());
    assert!(wire_has(&fixture.events()?, "to_agent", "session/prompt"));
    Ok(())
}
