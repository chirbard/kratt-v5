use super::{Fixture, TestResult, run, wait};
use std::fs;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

fn start(fixture: &Fixture) -> TestResult<Child> {
    Ok(fixture
        .command("detached-interrupt")
        .args(["--idle-limit-secs", "10", "--total-limit-secs", "20"])
        .spawn()?)
}

fn ready(fixture: &Fixture) -> TestResult<()> {
    let started = Instant::now();
    loop {
        if fixture.repo.join("heartbeat").is_file()
            && fs::read_to_string(fixture.events_path())?.contains("Partial answer before stall")
            && tracked_heartbeat(fixture)?
        {
            return Ok(());
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(20));
    }
}

fn cancel(child: Child, fixture: &Fixture) -> TestResult<()> {
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()?
            .success()
    );
    assert!(!wait(child)?.status.success());
    fixture.assert_finished("cancelled")?;
    assert!(super::wire_has(
        &fixture.events()?,
        "to_agent",
        "session/cancel"
    ));
    let pid = fs::read_to_string(fixture.repo.join("heartbeat.pid"))?.parse::<u32>()?;
    let status = fixture.status()?;
    let reaped = status["resources"]["reaped"]
        .as_array()
        .ok_or("missing reaped")?;
    super::assert_reported_pid(reaped, pid);
    Ok(())
}

fn shared_data_namespace_rejects_a_second_output_root_without_touching_owner() -> TestResult<()> {
    let fixture = Fixture::new()?;
    let child = start(&fixture)?;
    ready(&fixture)?;
    let events = fs::read(fixture.events_path())?;
    let status = fs::read(fixture.run.join("status.json"))?;
    let handover = fs::read(&fixture.handover)?;
    let other_out = fixture._root.path().join("other-output");
    let output = run(fixture
        .command("stop-end_turn")
        .arg("--out")
        .arg(&other_out))?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)?.contains("File exists"));
    assert_eq!(fs::read(fixture.events_path())?, events);
    assert_eq!(fs::read(fixture.run.join("status.json"))?, status);
    assert_eq!(fs::read(&fixture.handover)?, handover);
    assert_unpublished(&other_out);
    cancel(child, &fixture)?;
    assert!(!fixture.data.join("runs/brief/runner.lock").exists());
    assert!(run(&mut fixture.command("stop-end_turn"))?.status.success());
    Ok(())
}

fn concurrent_runs_keep_processes_and_artifacts_separate() -> TestResult<()> {
    let first = Fixture::new()?;
    let second = Fixture::new()?;
    let first_child = start(&first)?;
    let second_child = start(&second)?;
    ready(&first)?;
    ready(&second)?;
    assert_disjoint_pids(&first, &second)?;
    cancel(first_child, &first)?;
    let first_events = fs::read(first.events_path())?;
    let first_status = fs::read(first.run.join("status.json"))?;
    let first_handover = fs::read(&first.handover)?;
    let doctor = Command::new(env!("CARGO_BIN_EXE_kratt-v5"))
        .args(["doctor", "--kill", "--data-dir"])
        .arg(&first.data)
        .output()?;
    assert!(doctor.status.success());
    assert!(doctor.stdout.is_empty());
    let heartbeat = fs::read(second.repo.join("heartbeat"))?;
    thread::sleep(Duration::from_millis(250));
    assert_ne!(fs::read(second.repo.join("heartbeat"))?, heartbeat);
    assert_eq!(second.status()?["state"], "running");
    cancel(second_child, &second)?;
    assert_eq!(fs::read(first.events_path())?, first_events);
    assert_eq!(fs::read(first.run.join("status.json"))?, first_status);
    assert_eq!(fs::read(&first.handover)?, first_handover);
    let stopped = fs::read(second.repo.join("heartbeat"))?;
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fs::read(second.repo.join("heartbeat"))?, stopped);
    Ok(())
}

fn assert_disjoint_pids(first: &Fixture, second: &Fixture) -> TestResult<()> {
    let left: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(first.data.join("runs/brief/pids.json"))?)?;
    let right: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(second.data.join("runs/brief/pids.json"))?)?;
    assert!(!left.is_empty());
    assert!(!right.is_empty());
    for record in left {
        for other in &right {
            assert_ne!(record["pid"], other["pid"]);
        }
    }
    Ok(())
}

fn assert_unpublished(out: &std::path::Path) {
    assert!(!out.join("runs/brief/status.json").exists());
    assert!(!out.join("runs/brief/runner.lock").exists());
}

fn tracked_heartbeat(fixture: &Fixture) -> TestResult<bool> {
    let path = fixture.repo.join("heartbeat.pid");
    if !path.is_file() {
        return Ok(false);
    }
    let pid = fs::read_to_string(path)?.parse::<u32>()?;
    let records: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(fixture.data.join("runs/brief/pids.json"))?)?;
    for record in records {
        if record["pid"] == pid {
            return Ok(true);
        }
    }
    Ok(false)
}

#[test]
fn detached_children_and_concurrent_lock_owners_are_isolated() -> TestResult<()> {
    shared_data_namespace_rejects_a_second_output_root_without_touching_owner()?;
    concurrent_runs_keep_processes_and_artifacts_separate()
}
