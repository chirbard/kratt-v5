use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use crate::events::Shared;
use crate::status::{State, Status};
use crate::{MainResult, brief, cli::Options, client, events, git, status};

struct Artifacts {
    directory: PathBuf,
    handover: PathBuf,
    events: PathBuf,
    _lock: RunLock,
}

struct RunLock {
    path: PathBuf,
    _file: File,
}

struct WorkingDirectory(PathBuf);

impl WorkingDirectory {
    fn enter(path: &Path) -> MainResult<Self> {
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
    fn prepare(options: &Options) -> MainResult<Self> {
        let parent = &options.out;
        let Some(name) = options.brief.file_stem() else {
            return Err("brief has no name".into());
        };
        let directory = parent.join("runs").join(name);
        fs::create_dir_all(&directory)?;
        fs::create_dir_all(parent.join("handovers"))?;
        let path = directory.join("runner.lock");
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        let lock = RunLock { path, _file: file };
        let events = options.data_dir.join("runs").join(name);
        fs::create_dir_all(&events)?;
        let events = events.canonicalize()?.join("events.jsonl");
        let mut handover_name = name.to_os_string();
        handover_name.push(".md");
        Ok(Self {
            directory,
            handover: parent.join("handovers").join(handover_name),
            events,
            _lock: lock,
        })
    }
}

pub async fn run(mut options: Options) -> MainResult<()> {
    let mut brief = brief::parse(&fs::read_to_string(&options.brief)?)?;
    if let Some(mode) = &options.mode {
        brief.policy.agent_mode = Some(mode.clone());
    }
    options.mode = brief.policy.mode();
    let before = git::snapshot(&options.repo)?;
    let artifacts = Artifacts::prepare(&options)?;
    let events_path = artifacts.events.clone();
    let shared = events::Journal::open(&events_path)?;
    let mut status = Status::start(&options, before, events_path, brief.policy.clone());
    status.write(&artifacts.directory.join("status.json"))?;
    status::handover(&artifacts.handover, &*events::lock(&shared)?, &status)?;
    let result = match WorkingDirectory::enter(&options.repo) {
        Ok(_directory) => client::connect(&options, brief, &shared).await,
        Err(error) => Err(error),
    };
    finalize(&options, &artifacts, &shared, &mut status, result)?;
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

fn finalize(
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
    if let Some((forced, detail)) = &journal.termination {
        state = *forced;
        status.error = Some(detail.clone());
    }
    if reason.is_none() {
        reason = journal.completion_reason.clone();
    }
    status.permission_decisions = journal.decisions.len();
    status.model = journal.model.clone();
    status.effort = journal.effort.clone();
    status.mode = journal.mode.clone();
    status.mode_supported = journal.mode_supported;
    if let Some(session) = &journal.session {
        status.session_id = Some(session.to_string());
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
    status.write(&artifacts.directory.join("status.json"))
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
