use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

type TestResult<Output> = Result<Output, Box<dyn std::error::Error + Send + Sync>>;

#[path = "runner/concurrency.rs"]
mod concurrency;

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
        assert_eq!(self.status()?["mode"], "workspace-write");
        assert_eq!(self.status()?["mode_supported"], true);
        assert_eq!(self.status()?["session_id"], "fake-session");
        assert_eq!(
            self.status()?["repo"],
            serde_json::json!(self.repo.canonicalize()?)
        );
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

#[cfg(unix)]
#[test]
fn doctor_lists_and_kills_a_persisted_live_sleeper() -> TestResult<()> {
    require_ps()?;
    let fixture = Fixture::new()?;
    let mut sleeper = Command::new("sleep").arg("60").spawn()?;
    let pid = sleeper.id();
    let table = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()?;
    let started = String::from_utf8(table.stdout)?.trim().to_owned();
    let normalized = started.split_whitespace().collect::<Vec<_>>().join(" ");
    let run_dir = fixture.data.join("runs/sleeper");
    fs::create_dir_all(&run_dir)?;
    fs::write(
        run_dir.join("pids.json"),
        serde_json::to_vec(&[
            serde_json::json!({"pid":pid,"started":normalized,"command":"sleep 60"}),
        ])?,
    )?;
    let list = Command::new(env!("CARGO_BIN_EXE_kratt-v5"))
        .args(["doctor", "--data-dir"])
        .arg(&fixture.data)
        .output()?;
    assert!(String::from_utf8(list.stdout)?.contains(&format!("pid {pid}")));
    let killed = Command::new(env!("CARGO_BIN_EXE_kratt-v5"))
        .args(["doctor", "--data-dir"])
        .arg(&fixture.data)
        .arg("--kill")
        .output()?;
    assert!(killed.status.success());
    let _ = sleeper.wait()?;
    let after = Command::new(env!("CARGO_BIN_EXE_kratt-v5"))
        .args(["doctor", "--data-dir"])
        .arg(&fixture.data)
        .output()?;
    assert!(String::from_utf8(after.stdout)?.is_empty());
    Ok(())
}

fn require_ps() -> TestResult<()> {
    let output = match Command::new("ps").args(["-axo", "pid="]).output() {
        Ok(output) => output,
        Err(error) => {
            return Err(format!("ps is required; rerun with process-table access: {error}").into());
        }
    };
    assert!(
        output.status.success(),
        "ps is required; rerun with process-table access"
    );
    Ok(())
}

fn assert_reported_pid(entries: &[Value], pid: u32) {
    let mut reported = false;
    for entry in entries {
        if entry["pid"] == pid {
            reported = true;
        }
    }
    assert!(reported, "spinner pid must be reported");
}

#[path = "runner/reply.rs"]
mod reply;

fn crash_mid_turn_is_failed_with_partial_handover() -> TestResult<()> {
    let fixture = Fixture::new()?;
    assert!(!run(&mut fixture.command("crash"))?.status.success());
    fixture.assert_finished("failed")?;
    assert!(fixture.status()?["error"].is_string());
    assert!(fs::read_to_string(&fixture.handover)?.contains("Partial answer before crash"));
    assert!(wire_has(&fixture.events()?, "from_agent", "session/update"));
    Ok(())
}

fn final_text_does_not_finish_turn_and_post_turn_hang_is_bounded() -> TestResult<()> {
    let fixture = Fixture::new()?;
    let started = Instant::now();
    assert!(run(&mut fixture.command("delay"))?.status.success());
    assert!(started.elapsed() >= Duration::from_millis(400));
    assert!(run(&mut fixture.command("after-output"))?.status.success());
    fixture.assert_finished("done")?;
    Ok(())
}

fn initialization_is_bounded_and_v2_is_rejected() -> TestResult<()> {
    for (scenario, state) in [("setup-stall", "stalled"), ("v2", "failed")] {
        let fixture = Fixture::new()?;
        assert!(!run(&mut fixture.command(scenario))?.status.success());
        fixture.assert_finished(state)?;
    }
    Ok(())
}

#[path = "runner/continuation_wiring.rs"]
mod continuation_wiring;

#[test]
fn acp_messages_permissions_artifacts_and_shutdown() -> TestResult<()> {
    allowed_turn_records_wire_policy_config_and_diff()?;
    continuation_wiring::rejection_continues_same_session_to_done_with_last_handover()?;
    crash_mid_turn_is_failed_with_partial_handover()?;
    final_text_does_not_finish_turn_and_post_turn_hang_is_bounded()?;
    initialization_is_bounded_and_v2_is_rejected()?;
    configuration_wiring::configuration_errors_stop_before_prompt_and_missing_mode_continues()
}

#[path = "runner/configuration_wiring.rs"]
mod configuration_wiring;
