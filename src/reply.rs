use std::fs;
use std::path::{Path, PathBuf};

use crate::processes::Tracker;
use crate::status::{Status, Turn};
use crate::{MainResult, brief, cli::Options, events, runner};

pub async fn run(options: Options, path: PathBuf) -> MainResult<()> {
    let mut status: Status = serde_json::from_slice(&fs::read(&path)?)?;
    let number = status.turns.len().max(1);
    let artifacts = runner::Artifacts::reopen(&path, &status, number)?;
    status = serde_json::from_slice(&fs::read(&path)?)?;
    if status.state == crate::status::State::Running {
        return Err("cannot reply to a running status".into());
    }
    let mut message = brief::parse(&fs::read_to_string(&options.brief)?)?;
    if !message.has_policy {
        message.policy = status.policy.clone();
    }
    let shared = journal(&status, &options.brief, &message, number)?;
    let original: Status = serde_json::from_slice(&fs::read(&path)?)?;
    seed_turn(&mut status, &path)?;
    status.policy = message.policy.clone();
    status.state = crate::status::State::Running;
    status.ended = None;
    status.error = None;
    status.stop_reason = None;
    status.write(&path)?;
    let started = events::now();
    let mut tracker = Tracker::new(0);
    let result = match runner::WorkingDirectory::enter(&options.repo) {
        Ok(_directory) => runner::run_monitored(&options, message, &shared, &mut tracker).await,
        Err(error) => Err(error),
    };
    runner::cleanup(&options, &shared, &mut tracker)?;
    status.resources = tracker.resources;
    runner::finalize(&options, &artifacts, &shared, &mut status, result)?;
    finish(status, original, started, &artifacts.handover, &path)
}

fn journal(
    status: &Status,
    path: &Path,
    message: &brief::Brief,
    number: usize,
) -> MainResult<events::Shared> {
    let shared = events::Journal::append(&status.events_path, events::Usage::default())?;
    {
        let mut journal = events::lock(&shared)?;
        journal.record(serde_json::json!({"type":"reply","n":number,"message":path}));
        journal.record(serde_json::json!({"type":"reply_policy","stored":status.policy,"effective":message.policy}));
        journal.model = status.model.clone();
        journal.effort = status.effort.clone();
        journal.mode = status.mode.clone();
        journal.mode_supported = status.mode_supported;
        journal.quota = status.quota.clone();
        journal.check()?;
    }
    Ok(shared)
}

fn seed_turn(status: &mut Status, path: &Path) -> MainResult<()> {
    if !status.turns.is_empty() {
        return Ok(());
    }
    let directory = path.parent().ok_or("invalid status path")?;
    let name = directory
        .file_name()
        .ok_or("invalid run name")?
        .to_string_lossy();
    let root = directory
        .parent()
        .ok_or("invalid status path")?
        .parent()
        .ok_or("invalid status path")?;
    status.turns.push(Turn {
        kind: "run".into(),
        number: 0,
        started: status.started,
        ended: status.ended.ok_or("status missing end time")?,
        stop_reason: status.stop_reason.clone(),
        usage: status.usage.clone(),
        handover: root.join("handovers").join(format!("{name}.md")),
    });
    Ok(())
}

fn finish(
    mut status: Status,
    mut original: Status,
    started: u128,
    handover: &Path,
    path: &Path,
) -> MainResult<()> {
    if let Some(error) = &status.error
        && error.contains("agent can't reopen sessions")
    {
        original.error = status.error;
        original.write(path)?;
        return Err("agent can't reopen sessions".into());
    }
    status.turns.push(Turn {
        kind: "reply".into(),
        number: status.turns.len(),
        started,
        ended: events::now(),
        stop_reason: status.stop_reason.clone(),
        usage: status.last_turn_usage.clone(),
        handover: handover.into(),
    });
    status.usage.add(&original.usage);
    status.permission_decisions += original.permission_decisions;
    status.write(path)?;
    println!("{:?}: {}", status.state, handover.display());
    if status.state != crate::status::State::Done {
        return Err(format!("reply ended {:?}; see {}", status.state, path.display()).into());
    }
    Ok(())
}
