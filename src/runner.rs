use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::events::Shared;
use crate::processes::{self, Tracker};
use crate::status::{State, Status};
use crate::{MainResult, brief, cli::Options, client, events, git, status};

pub(crate) struct Artifacts {
    pub(crate) directory: PathBuf,
    pub(crate) handover: PathBuf,
    events: PathBuf,
    _lock: RunLock,
    _data_lock: RunLock,
}

pub(crate) struct RunLock {
    path: PathBuf,
    _file: File,
}

pub(crate) struct WorkingDirectory(PathBuf);

impl RunLock {
    pub(crate) fn acquire(path: PathBuf) -> MainResult<Self> {
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        Ok(Self { path, _file: file })
    }
}

impl WorkingDirectory {
    pub(crate) fn enter(path: &Path) -> MainResult<Self> {
        let previous = std::env::current_dir()?;
        std::env::set_current_dir(path)?;
        Ok(Self(previous))
    }
}

impl Drop for WorkingDirectory {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Artifacts {
    pub(crate) fn reopen(path: &Path, status: &Status, number: usize) -> MainResult<Self> {
        let directory = path.parent().ok_or("invalid status path")?.to_path_buf();
        let name = directory
            .file_name()
            .ok_or("invalid run name")?
            .to_string_lossy();
        let root = directory
            .parent()
            .ok_or("invalid status path")?
            .parent()
            .ok_or("invalid status path")?;
        let handover = root
            .join("handovers")
            .join(format!("{name}-reply-{number}.md"));
        let lock = RunLock::acquire(directory.join("runner.lock"))?;
        let events = status.events_path.clone();
        let data = events.parent().ok_or("invalid events path")?;
        let data_lock = RunLock::acquire(data.join("runner.lock"))?;
        Ok(Self {
            directory,
            handover,
            events,
            _lock: lock,
            _data_lock: data_lock,
        })
    }

    fn prepare(options: &Options) -> MainResult<Self> {
        let parent = &options.out;
        let Some(name) = options.brief.file_stem() else {
            return Err("brief has no name".into());
        };
        let directory = parent.join("runs").join(name);
        fs::create_dir_all(&directory)?;
        fs::create_dir_all(parent.join("handovers"))?;
        let path = directory.join("runner.lock");
        let lock = RunLock::acquire(path)?;
        let events = options.data_dir.join("runs").join(name);
        fs::create_dir_all(&events)?;
        // Different output roots can still share this event/PID namespace.
        let data_lock = RunLock::acquire(events.join("runner.lock"))?;
        let events = events.canonicalize()?.join("events.jsonl");
        let mut handover_name = name.to_os_string();
        handover_name.push(".md");
        Ok(Self {
            directory,
            handover: parent.join("handovers").join(handover_name),
            events,
            _lock: lock,
            _data_lock: data_lock,
        })
    }
}

pub async fn run(mut options: Options) -> MainResult<()> {
    let mut brief = brief::parse(&fs::read_to_string(&options.brief)?)?;
    options.mode = crate::configuration::effective_mode(
        &options.agent,
        &mut brief.policy,
        options.mode.as_deref(),
    );
    let before = git::snapshot(&options.repo)?;
    let artifacts = Artifacts::prepare(&options)?;
    let events_path = artifacts.events.clone();
    let shared = events::Journal::open(&events_path)?;
    let mut status = Status::start(&options, before, events_path, brief.policy.clone());
    status.write(&artifacts.directory.join("status.json"))?;
    status::handover(&artifacts.handover, &*events::lock(&shared)?, &status)?;
    let mut tracker = Tracker::new(0);
    let result = match validate_mode(&options) {
        Err(error) => Err(error),
        Ok(()) => match WorkingDirectory::enter(&options.repo) {
            Ok(_directory) => run_monitored(&options, brief, &shared, &mut tracker).await,
            Err(error) => Err(error),
        },
    };
    cleanup(&options, &shared, &mut tracker)?;
    status.resources = tracker.resources;
    finalize(&options, &artifacts, &shared, &mut status, result)?;
    status.write(&artifacts.directory.join("status.json"))?;
    println!("{:?}: {}", status.state, artifacts.handover.display());
    if status.state != State::Done {
        return Err(format!(
            "run ended {:?}; see {}",
            status.state,
            artifacts.directory.join("status.json").display()
        )
        .into());
    }
    Ok(())
}

pub(crate) async fn run_monitored(
    options: &Options,
    brief: brief::Brief,
    shared: &Shared,
    tracker: &mut Tracker,
) -> MainResult<client::Outcome> {
    let mut result = Box::pin(client::connect(options, brief, shared));
    let mut tick = tokio::time::interval(options.sample);
    let mut discover = tokio::time::interval(std::time::Duration::from_millis(100));
    let mut sampling_failed = false;
    loop {
        tokio::select! {
            value = &mut result => {
                let journal = events::lock(shared)?;
                tracker.attach_adapter(std::process::id(), &journal.final_process_table);
                tracker.remember_descendants(&journal.final_process_table);
                return value;
            },
            _ = discover.tick() => {
                let table = processes::snapshot()?;
                tracker.attach_adapter(std::process::id(), &table);
                tracker.remember_descendants(&table);
                write_pids(options, tracker)?;
            }
            _ = tick.tick() => {
                match processes::snapshot() {
                    Ok(table) => {
                        sample_resources(options, shared, tracker, &table)?;
                        write_pids(options, tracker)?;
                    }
                    Err(error) if !sampling_failed => { eprintln!("process sampling unavailable: {error}"); sampling_failed = true; }
                    Err(_) => {}
                }
            }
        }
    }
}

fn sample_resources(
    options: &Options,
    shared: &Shared,
    tracker: &mut Tracker,
    table: &[processes::ProcInfo],
) -> MainResult<()> {
    let quiet = events::lock(shared)?.last_update;
    let config = processes::SampleConfig {
        now: Instant::now(),
        quiet_since: quiet,
        threshold: options.spin,
        cpu_limit: options.spin_cpu,
    };
    for process in tracker.sample(table, config) {
        eprintln!(
            "spinning: pid {} cpu {:.1}% for {}s: {}",
            process.pid, process.cpu_percent, process.seconds, process.command
        );
    }
    Ok(())
}

pub(crate) fn cleanup(options: &Options, shared: &Shared, tracker: &mut Tracker) -> MainResult<()> {
    if let Err(error) = processes::reap(tracker, options.grace) {
        events::lock(shared)?.error = Some(format!("process reaping failed: {error}"));
    }
    if let Err(error) = write_pids(options, tracker) {
        events::lock(shared)?.error = Some(format!("writing pids failed: {error}"));
    }
    Ok(())
}

fn write_pids(options: &Options, tracker: &Tracker) -> MainResult<()> {
    let name = match &options.run_name {
        Some(name) => name.as_os_str(),
        None => options.brief.file_stem().ok_or("brief has no name")?,
    };
    processes::write_pids(
        &options.data_dir.join("runs").join(name).join("pids.json"),
        tracker,
    )
}

fn validate_mode(options: &Options) -> MainResult<()> {
    if let Some(mode) = &options.mode {
        return client::validate_mode(&options.agent, mode);
    }
    Ok(())
}

pub(crate) fn finalize(
    options: &Options,
    artifacts: &Artifacts,
    shared: &Shared,
    status: &mut Status,
    result: MainResult<client::Outcome>,
) -> MainResult<()> {
    let journal = events::lock(shared)?;
    let (mut state, reason) = outcome_state(status, result, &journal);
    if let Err(error) = finish_diff(options, status) {
        status.error = Some(error.to_string());
        state = State::Failed;
    }
    status.finish(state, reason)?;
    // Publish status even when writing the handover fails, then report the failure.
    if let Err(error) = status::handover(&artifacts.handover, &journal, status) {
        status.state = State::Failed;
        status.error = Some(error.to_string());
    }
    Ok(())
}

fn outcome_state(
    status: &mut Status,
    result: MainResult<client::Outcome>,
    journal: &events::Journal,
) -> (State, Option<String>) {
    let (mut state, mut reason) = match result {
        Ok(outcome) => {
            status.error = outcome.detail;
            (outcome.state, outcome.stop_reason)
        }
        Err(error) => {
            status.error = Some(error.to_string());
            (State::Failed, None)
        }
    };
    apply_journal(status, journal);
    if let Some((forced, detail)) = &journal.termination {
        state = *forced;
        status.error = Some(detail.clone());
    }
    if reason.is_none() {
        reason = journal.completion_reason.clone();
    }
    if let Err(error) = journal.check() {
        status.error = Some(error.to_string());
        state = State::Failed;
    }
    (state, reason)
}

fn apply_journal(status: &mut Status, journal: &events::Journal) {
    status.permission_decisions = journal.decisions.len();
    status.collect_journal(journal);
    status.last_turn_usage = journal.usage.clone();
    status.model = journal.model.clone();
    status.effort = journal.effort.clone();
    status.mode = journal.mode.clone();
    status.mode_supported = journal.mode_supported;
    if let Some(session) = &journal.session {
        status.session_id = Some(session.to_string());
    }
}

fn finish_diff(options: &Options, status: &mut Status) -> MainResult<()> {
    let after = git::snapshot(&options.repo)?;
    status.diff_stat.committed = git::committed(&options.repo, &status.diff_stat.before, &after)?;
    status.diff_stat.after = Some(after);
    Ok(())
}
#[cfg(test)]
mod tests {
    use crate::{MainResult, cli::Options};

    #[test]
    fn handover_name_keeps_dots_in_brief_stem() -> MainResult<()> {
        let directory = tempfile::tempdir()?;
        let brief = directory.path().join("task.v2.md");
        std::fs::write(&brief, "test")?;
        let arguments = vec![
            brief.display().to_string(),
            "--repo".into(),
            directory.path().display().to_string(),
            "--data-dir".into(),
            directory.path().join("data").display().to_string(),
        ];
        let options = Options::parse(&arguments)?;
        let artifacts = super::Artifacts::prepare(&options)?;
        assert_eq!(
            artifacts.handover.file_name(),
            Some(std::ffi::OsStr::new("task.v2.md"))
        );
        Ok(())
    }
}

#[cfg(test)]
mod outcome_tests {
    use super::outcome_state;
    use crate::{
        MainResult,
        client::Outcome,
        events,
        status::{self, State},
    };
    use std::time::Instant;

    #[test]
    fn errors_and_watchdog_override_cancelled_responses_without_losing_metadata() -> MainResult<()>
    {
        let shared = events::Journal::memory(Instant::now());
        let mut status = status::fixture()?;
        let mut journal = events::lock(&shared)?;
        journal.session = Some("fake-session".into());
        journal.mode = Some("read-only".into());
        journal.completion_reason = Some("cancelled".into());
        let (state, reason) = outcome_state(&mut status, Err("3 continuations".into()), &journal);
        assert_failed_metadata(state, reason, &status);
        for forced in [State::Stalled, State::Cancelled] {
            journal.termination = Some((forced, "runner cancellation".into()));
            let result = Ok(Outcome {
                state: State::Done,
                stop_reason: Some("end_turn".into()),
                detail: None,
            });
            let (state, reason) = outcome_state(&mut status, result, &journal);
            assert_eq!(state, forced);
            assert_eq!(reason.as_deref(), Some("end_turn"));
            assert_eq!(status.error.as_deref(), Some("runner cancellation"));
        }
        journal.error = Some("disk failure".into());
        let (state, _) = outcome_state(&mut status, Err("crash".into()), &journal);
        assert_eq!(state, State::Failed);
        assert_eq!(
            status.error.as_deref(),
            Some("event log failed: disk failure")
        );
        Ok(())
    }
    fn assert_failed_metadata(
        state: State,
        reason: Option<String>,
        status: &crate::status::Status,
    ) {
        assert_eq!(state, State::Failed);
        assert_eq!(reason.as_deref(), Some("cancelled"));
        assert_eq!(status.session_id.as_deref(), Some("fake-session"));
        assert_eq!(status.mode.as_deref(), Some("read-only"));
        assert_eq!(status.error.as_deref(), Some("3 continuations"));
    }
}

#[cfg(test)]
mod artifact_tests {
    use crate::{MainResult, cli::Options};

    #[test]
    fn output_root_moves_artifacts_and_events_stay_outside_the_vault() -> MainResult<()> {
        let root = tempfile::tempdir()?;
        let vault = root.path().join("vault");
        std::fs::create_dir(&vault)?;
        let brief = vault.join("brief.md");
        std::fs::write(&brief, "Survey.")?;
        let out = root.path().join("custom/artifacts");
        let arguments = vec![
            brief.display().to_string(),
            "--repo".into(),
            root.path().display().to_string(),
            "--out".into(),
            out.display().to_string(),
            "--data-dir".into(),
            root.path().join("data").display().to_string(),
        ];
        let options = Options::parse(&arguments)?;
        let artifacts = super::Artifacts::prepare(&options)?;
        assert_eq!(artifacts.directory, out.join("runs/brief"));
        assert_eq!(artifacts.handover, out.join("handovers/brief.md"));
        assert!(!vault.join("runs/brief").exists());
        assert!(!vault.join("handovers/brief.md").exists());
        assert!(!artifacts.events.starts_with(vault.canonicalize()?));
        assert!(!artifacts.directory.join("events.jsonl").exists());
        Ok(())
    }
}

#[cfg(test)]
mod forced_stop_tests {
    use crate::{
        MainResult,
        client::Outcome,
        events,
        status::{self, State},
    };
    use std::time::Instant;

    #[test]
    fn acknowledged_cancel_keeps_stop_reason_but_cannot_override_forced_state() -> MainResult<()> {
        let shared = events::Journal::memory(Instant::now());
        let mut status = status::fixture()?;
        let mut journal = events::lock(&shared)?;
        for forced in [State::Stalled, State::Cancelled] {
            journal.termination = Some((forced, "runner deadline or SIGINT".into()));
            let result = Ok(Outcome {
                state: State::Cancelled,
                stop_reason: Some("cancelled".into()),
                detail: None,
            });
            let (state, reason) = super::outcome_state(&mut status, result, &journal);
            assert_eq!(state, forced);
            assert_eq!(reason.as_deref(), Some("cancelled"));
            assert_eq!(status.error.as_deref(), Some("runner deadline or SIGINT"));
        }
        Ok(())
    }
}
