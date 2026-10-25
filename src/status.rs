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
        Self::start_at(options, before, events_path, policy, events::now())
    }

    pub(crate) fn start_at(
        options: &Options,
        before: Snapshot,
        events_path: PathBuf,
        policy: Policy,
        now: u128,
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
            started: now,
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
        self.finish_at(state, stop_reason, events::now())
    }

    fn finish_at(
        &mut self,
        state: State,
        stop_reason: Option<String>,
        now: u128,
    ) -> MainResult<()> {
        if self.state != State::Running || state == State::Running {
            return Err("only running -> terminal status transitions are valid".into());
        }
        self.state = state;
        self.stop_reason = stop_reason;
        self.ended = Some(now);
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
    atomic_write(
        path,
        render_handover(&journal.text, &journal.decisions, status).as_bytes(),
    )
}

fn render_handover(
    message: &str,
    decisions: &[crate::policy::Decision],
    status: &Status,
) -> String {
    let mut text = message.to_owned();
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
    for decision in decisions {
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
    text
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

#[cfg(test)]
pub(crate) fn fixture() -> MainResult<Status> {
    Ok(serde_json::from_value(serde_json::json!({
        "state":"running", "stop_reason":null, "agent":"codex",
        "adapter_version":"override (unverified)", "model":null,"effort":null,
        "mode":null,"mode_supported":null,"session_id":"same", "repo":"/repo",
        "policy":{},"started":100,"ended":null,"permission_decisions":0,
        "diff_stat":{"before":{"head":null,"stat":"","worktree":""},
            "after":null,"committed":""},
        "events_path":"/data/runs/brief/events.jsonl",
        "resources":ResourceStatus::default(), "usage":events::Usage::default(),
        "quota":null,"error":null
    }))?)
}

#[cfg(test)]
mod rendering_tests {
    use super::{State, fixture, render_handover};
    use crate::{
        MainResult,
        policy::Decision,
        processes::{Reaped, Spinning},
    };
    use serde_json::json;

    #[test]
    fn status_transitions_take_an_explicit_clock_and_keep_terminal_states_final() -> MainResult<()>
    {
        for state in [State::Done, State::Failed, State::Stalled, State::Cancelled] {
            let mut status = fixture()?;
            assert!(status.finish_at(State::Running, None, 200).is_err());
            status.finish_at(state, Some("end_turn".into()), 200_100)?;
            assert_eq!(status.state, state);
            assert_eq!(status.ended, Some(200_100));
            assert_eq!(status.stop_reason.as_deref(), Some("end_turn"));
            assert!(status.finish_at(State::Failed, None, 300_100).is_err());
            assert_eq!(status.ended, Some(200_100));
        }
        Ok(())
    }

    #[test]
    fn handover_has_only_last_text_all_rejections_and_resource_warnings() -> MainResult<()> {
        let mut status = fixture()?;
        status.state = State::Done;
        status.resources.spinning.push(Spinning {
            pid: 42,
            command: "spinner".into(),
            cpu_percent: 96.0,
            seconds: 200,
        });
        status.resources.reaped.push(Reaped {
            pid: 42,
            command: "spinner".into(),
        });
        let rejected = Decision {
            allowed: false,
            rule: "unmatched action".into(),
            tool_call: json!({"command":"git push"}),
            option_id: Some("cancel".into()),
        };
        let allowed = Decision {
            allowed: true,
            ..rejected.clone()
        };
        let text = render_handover(
            "Last turn handover.\n",
            &[allowed, rejected.clone(), rejected],
            &status,
        );
        assert!(text.starts_with("Last turn handover.\n"));
        assert_eq!(text.matches("## Rejected permissions").count(), 1);
        assert_eq!(text.matches("git push").count(), 2);
        assert_eq!(text.matches("unmatched action").count(), 2);
        assert!(text.contains("Spinning pid 42 (96.0% CPU for 200s)"));
        assert!(text.contains("Reaped pid 42: `spinner`"));
        assert!(!text.contains("Runner state"));
        Ok(())
    }

    #[test]
    fn partial_answer_and_failure_detail_survive_a_crash_or_deadline() -> MainResult<()> {
        for state in [State::Failed, State::Stalled, State::Cancelled] {
            let mut status = fixture()?;
            status.state = state;
            status.error = Some("failure detail".into());
            let text = render_handover("Partial answer before crash", &[], &status);
            assert!(text.contains("Partial answer before crash"));
            assert!(text.contains(&format!("Runner state: {state:?}")));
            assert!(text.contains("Runner detail: failure detail"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod rejection_tests {
    use crate::{MainResult, policy::Decision};
    use serde_json::json;

    #[test]
    fn all_four_refusals_are_listed_and_only_last_turn_text_is_rendered() -> MainResult<()> {
        let mut status = super::fixture()?;
        status.state = super::State::Failed;
        let decision = Decision {
            allowed: false,
            rule: "default: reject unmatched or insufficiently described action".into(),
            tool_call: json!({"command":"cargo clippy --all-targets -- -D warnings"}),
            option_id: Some("cancel".into()),
        };
        for count in 1..=4 {
            let message = format!("Cancelled turn {count}.\n");
            let text = super::render_handover(&message, &vec![decision.clone(); count], &status);
            assert!(text.starts_with(&message));
            assert_eq!(
                text.matches("cargo clippy --all-targets -- -D warnings")
                    .count(),
                count
            );
            assert_eq!(text.matches(&decision.rule).count(), count);
            if count > 1 {
                assert!(!text.contains(&format!("Cancelled turn {}", count - 1)));
            }
        }
        Ok(())
    }
}
