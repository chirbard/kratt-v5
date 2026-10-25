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
    record_reply(&mut status, &original, started, events::now(), handover);
    status.write(path)?;
    println!("{:?}: {}", status.state, handover.display());
    if status.state != crate::status::State::Done {
        return Err(format!("reply ended {:?}; see {}", status.state, path.display()).into());
    }
    Ok(())
}

fn record_reply(
    status: &mut Status,
    original: &Status,
    started: u128,
    ended: u128,
    handover: &Path,
) {
    status.turns.push(Turn {
        kind: "reply".into(),
        number: status.turns.len(),
        started,
        ended,
        stop_reason: status.stop_reason.clone(),
        usage: status.last_turn_usage.clone(),
        handover: handover.into(),
    });
    status.usage.add(&original.usage);
    status.permission_decisions += original.permission_decisions;
}

#[cfg(test)]
mod tests {
    use super::{record_reply, seed_turn};
    use crate::{
        MainResult,
        events::Usage,
        status::{self, State},
    };
    use std::path::Path;

    #[test]
    fn turn_history_usage_and_permission_counts_accumulate_without_replacing_run() -> MainResult<()>
    {
        let mut original = status::fixture()?;
        original.state = State::Done;
        original.ended = Some(200);
        original.usage = Usage {
            total: 10,
            cached_read: 1,
            ..Usage::default()
        };
        original.permission_decisions = 1;
        let mut status = status::fixture()?;
        status.ended = original.ended;
        status.usage = original.usage.clone();
        seed_turn(&mut status, Path::new("/out/runs/brief/status.json"))?;
        seed_turn(&mut status, Path::new("/out/runs/brief/status.json"))?;
        assert_eq!(status.turns.len(), 1);
        for number in 1..=2 {
            status.usage = Usage {
                total: 10,
                cached_read: 1,
                ..Usage::default()
            };
            status.last_turn_usage = status.usage.clone();
            status.permission_decisions = 1;
            let handover = format!("/out/handovers/brief-reply-{number}.md");
            record_reply(&mut status, &original, 300, 400, Path::new(&handover));
            assert_accumulated_reply(&status, number);
            original.usage = status.usage.clone();
            original.permission_decisions = status.permission_decisions;
        }
        assert_eq!(status.turns[0].kind, "run");
        assert_eq!(status.turns[0].number, 0);
        assert_eq!(
            status.turns[0].handover,
            Path::new("/out/handovers/brief.md")
        );
        Ok(())
    }
    fn assert_accumulated_reply(status: &crate::status::Status, number: usize) {
        assert_eq!(status.turns[number].number, number);
        assert_eq!(status.turns[number].kind, "reply");
        assert_eq!(status.turns[number].usage.total, 10);
        assert_eq!(status.turns[number].started, 300);
        assert_eq!(status.turns[number].ended, 400);
        assert_eq!(status.usage.total, 10 * (number as u64 + 1));
        assert_eq!(status.permission_decisions, number + 1);
    }
}

#[cfg(test)]
mod cancellation_tests {
    use crate::{
        MainResult,
        status::{self, State},
    };
    use std::path::Path;

    #[test]
    fn stalled_reply_still_records_its_number_reason_usage_and_handover() -> MainResult<()> {
        let mut original = status::fixture()?;
        original.state = State::Done;
        original.ended = Some(200);
        let mut status = status::fixture()?;
        status.ended = Some(200);
        super::seed_turn(&mut status, Path::new("/out/runs/brief/status.json"))?;
        status.state = State::Stalled;
        status.stop_reason = Some("cancelled".into());
        status.last_turn_usage.total = 10;
        super::record_reply(
            &mut status,
            &original,
            300,
            400,
            Path::new("/out/handovers/brief-reply-1.md"),
        );
        assert_eq!(status.state, State::Stalled);
        assert_eq!(status.turns[1].number, 1);
        assert_eq!(status.turns[1].stop_reason.as_deref(), Some("cancelled"));
        assert_eq!(status.turns[1].usage.total, 10);
        assert_eq!(
            status.turns[1].handover,
            Path::new("/out/handovers/brief-reply-1.md")
        );
        Ok(())
    }
}
