use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::MainResult;
use crate::cli::Options;
use crate::events::{self, Journal};
use crate::git::Snapshot;
use crate::policy::Policy;
use crate::processes::ResourceStatus;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Done,
    Failed,
    Stalled,
    Cancelled,
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub state: State,
    pub stop_reason: Option<String>,
    pub agent: String,
    pub adapter_version: String,
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub adapter_args: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub mode_supported: Option<bool>,
    pub session_id: Option<String>,
    pub repo: PathBuf,
    pub policy: Policy,
    pub started: u128,
    pub ended: Option<u128>,
    pub permission_decisions: usize,
    pub diff_stat: DiffStat,
    pub events_path: PathBuf,
    pub resources: ResourceStatus,
    pub usage: events::Usage,
    pub quota: serde_json::Value,
    #[serde(default)]
    pub last_turn_usage: events::Usage,
    #[serde(default)]
    pub turns: Vec<Turn>,
    pub error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Turn {
    pub kind: String,
    #[serde(rename = "n")]
    pub number: usize,
    pub started: u128,
    pub ended: u128,
    pub stop_reason: Option<String>,
    pub usage: events::Usage,
    pub handover: PathBuf,
}

#[derive(Serialize, Deserialize)]
pub struct DiffStat {
    pub before: Snapshot,
    pub after: Option<Snapshot>,
    pub committed: String,
}

impl Status {
    pub fn start(
        options: &Options,
        before: Snapshot,
        events_path: PathBuf,
        policy: Policy,
    ) -> Self {
        Self {
            state: State::Running,
            stop_reason: None,
            agent: options.agent.clone(),
            adapter_version: options.version().into(),
            adapter: options.adapter.clone(),
            adapter_args: options.adapter_args.clone(),
            model: None,
            effort: None,
            mode: None,
            mode_supported: None,
            session_id: None,
            repo: options.repo.clone(),
            policy,
            started: events::now(),
            ended: None,
            permission_decisions: 0,
            diff_stat: DiffStat {
                before,
                after: None,
                committed: String::new(),
            },
            events_path,
            error: None,
            resources: ResourceStatus::default(),
            usage: events::Usage::default(),
            quota: serde_json::Value::Null,
            last_turn_usage: events::Usage::default(),
            turns: Vec::new(),
        }
    }

    pub fn finish(&mut self, state: State, stop_reason: Option<String>) -> MainResult<()> {
        if self.state != State::Running || state == State::Running {
            return Err("only running -> terminal status transitions are valid".into());
        }
        self.state = state;
        self.stop_reason = stop_reason;
        self.ended = Some(events::now());
        Ok(())
    }

    pub fn write(&self, path: &Path) -> MainResult<()> {
        atomic_write(path, &serde_json::to_vec_pretty(self)?)
    }

    pub fn collect_journal(&mut self, journal: &Journal) {
        self.usage = journal.usage.clone();
        self.quota = journal.quota.clone();
    }
}

pub fn handover(path: &Path, journal: &Journal, status: &Status) -> MainResult<()> {
    let mut text = journal.text.clone();
    text.push('\n');
    if status.state != State::Done {
        text.push_str(&format!("\nRunner state: {:?}\n", status.state));
    }
    if let Some(error) = &status.error {
        text.push_str(&format!("\nRunner detail: {error}\n"));
    }
    if !status.resources.spinning.is_empty() || !status.resources.reaped.is_empty() {
        text.push_str("\n## Processes\n");
        for process in &status.resources.spinning {
            text.push_str(&format!(
                "\n- Spinning pid {} ({:.1}% CPU for {}s): `{}`",
                process.pid, process.cpu_percent, process.seconds, process.command
            ));
        }
        for process in &status.resources.reaped {
            text.push_str(&format!(
                "\n- Reaped pid {}: `{}`",
                process.pid, process.command
            ));
        }
        text.push('\n');
    }
    let mut heading = false;
    for decision in &journal.decisions {
        if decision.allowed {
            continue;
        }
        if !heading {
            text.push_str("\n## Rejected permissions\n");
            heading = true;
        }
        text.push_str(&format!(
            "\n- {}\n  Tool: `{}`\n",
            decision.rule, decision.tool_call
        ));
    }
    atomic_write(path, text.as_bytes())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> MainResult<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes)?;
    fs::rename(temporary, path)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::{State, Status};
    use crate::{MainResult, cli::Options, git::Snapshot};

    #[test]
    fn status_can_finish_once_with_each_terminal_state() -> MainResult<()> {
        let repo = tempfile::tempdir()?;
        let brief = repo.path().join("brief.md");
        std::fs::write(&brief, "test")?;
        let arguments = vec![
            brief.display().to_string(),
            "--repo".into(),
            repo.path().display().to_string(),
        ];
        let options = Options::parse(&arguments)?;
        for state in [State::Done, State::Failed, State::Stalled, State::Cancelled] {
            let before = Snapshot {
                head: None,
                stat: String::new(),
                worktree: String::new(),
            };
            let mut status = Status::start(
                &options,
                before,
                repo.path().join("events.jsonl"),
                crate::policy::Policy::default(),
            );
            assert_eq!(status.state, State::Running);
            assert!(status.ended.is_none());
            assert!(status.finish(State::Running, None).is_err());
            status.finish(state, Some("end_turn".into()))?;
            assert_eq!(status.state, state);
            assert!(status.ended.is_some());
            assert!(status.finish(State::Failed, None).is_err());
        }
        Ok(())
    }
}
