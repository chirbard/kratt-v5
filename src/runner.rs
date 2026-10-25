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
    if let Some(mode) = &options.mode {
        brief.policy.agent_mode = Some(mode.clone());
    }
    options.mode = crate::configuration::selected_mode(&options.agent, &brief.policy);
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
                        let quiet = events::lock(shared)?.last_update;
                        tracker.sample(&table, processes::SampleConfig { now: Instant::now(), quiet_since: quiet, threshold: options.spin, cpu_limit: options.spin_cpu });
                        write_pids(options, tracker)?;
                    }
                    Err(error) if !sampling_failed => { eprintln!("process sampling unavailable: {error}"); sampling_failed = true; }
                    Err(_) => {}
                }
            }
        }
    }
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
    let journal = events::lock(shared)?;
    apply_journal(status, &journal);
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
