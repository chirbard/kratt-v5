use std::path::PathBuf;
use std::time::Duration;

use agent_client_protocol::{AcpAgent, AcpAgentConfig};

use crate::MainResult;

pub const FLAGS: &str = "\nFlags:\n\
  --repo <dir>                 Required repository working directory\n\
  --agent codex|claude         Adapter (default: codex)\n\
  --effort low|medium|high     Select an advertised reasoning effort\n\
  --model <id>                 Select an advertised model (default: agent's)\n\
  --mode <id>                  Override policy's adapter mode; no full access\n\
  --out <dir>                  Handover/status root (default: brief's directory)\n\
  --data-dir <dir>            Events root (default: ~/.local/share/kratt-v5)\n\
  --total-limit-secs <n>       Whole-run deadline (default: 1800)\n\
  --idle-limit-secs <n>        No session/update deadline (default: 300)\n\
  --cancel-grace-secs <n>      Grace before process-tree kill (default: 3)\n\
  --sample-secs <n>            Process sampling interval (default: 15)\n\
  --spin-cpu <n>               Spinning CPU threshold (default: 90)\n\
  --spin-secs <n>              Spinning duration threshold (default: 180)\n\
  --adapter <executable>      Override adapter for testing; no shell\n\
  --adapter-arg <arg>         Repeat for each override argument\n\
  -h, --help                 Print modes and flags\n";

#[derive(Clone)]
pub struct Options {
    pub brief: PathBuf,
    pub run_name: Option<std::ffi::OsString>,
    pub session_id: Option<String>,
    pub repo: PathBuf,
    pub agent: String,
    pub effort: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub out: PathBuf,
    pub data_dir: PathBuf,
    pub total: Duration,
    pub idle: Duration,
    pub grace: Duration,
    pub sample: Duration,
    pub spin_cpu: f32,
    pub spin: Duration,
    pub adapter: Option<String>,
    pub adapter_args: Vec<String>,
}

impl Options {
    pub fn reply(
        status_path: PathBuf,
        message: PathBuf,
        flags: &[String],
    ) -> MainResult<(Self, PathBuf)> {
        let status_path = status_path.canonicalize()?;
        let status: crate::status::Status = serde_json::from_slice(&std::fs::read(&status_path)?)?;
        if status.state == crate::status::State::Running {
            return Err("cannot reply to a running status".into());
        }
        let mut options = Self::defaults(message);
        options.agent = status.agent;
        options.repo = status.repo;
        options.session_id = Some(status.session_id.ok_or("status missing session id")?);
        options.model = status.model;
        options.effort = status.effort;
        options.mode = status.mode;
        options.adapter = status.adapter;
        options.adapter_args = status.adapter_args;
        if options.adapter.is_none() && status.adapter_version == "override (unverified)" {
            return Err("status does not record the override adapter executable".into());
        }
        let directory = status_path.parent().ok_or("invalid status path")?;
        options.out = directory
            .parent()
            .ok_or("invalid status path")?
            .parent()
            .ok_or("invalid status path")?
            .into();
        let events = status.events_path.parent().ok_or("invalid events path")?;
        options.data_dir = events
            .parent()
            .ok_or("invalid events path")?
            .parent()
            .ok_or("invalid events path")?
            .into();
        options.run_name = Some(directory.file_name().ok_or("invalid run name")?.into());
        options.reply_flags(flags)?;
        options.validate()?;
        Ok((options, status_path))
    }

    fn reply_flags(&mut self, flags: &[String]) -> MainResult<()> {
        for pair in flags.chunks(2) {
            let [flag, value] = pair else {
                return Err("missing reply flag value".into());
            };
            if !["--idle-limit-secs", "--total-limit-secs"].contains(&flag.as_str()) {
                return Err(format!("unsupported reply flag {flag}").into());
            }
            self.set(flag, value)?;
        }
        Ok(())
    }

    pub fn parse(arguments: &[String]) -> MainResult<Self> {
        let Some(brief) = arguments.first() else {
            return Err("run requires <brief.md>; see --help".into());
        };
        let mut options = Self::defaults(PathBuf::from(brief));
        for pair in arguments[1..].chunks(2) {
            let [flag, value] = pair else {
                return Err(format!("missing value for {}", pair[0]).into());
            };
            options.set(flag, value)?;
        }
        options.validate()?;
        Ok(options)
    }

    fn defaults(brief: PathBuf) -> Self {
        Self {
            brief,
            session_id: None,
            run_name: None,
            repo: PathBuf::new(),
            agent: "codex".into(),
            effort: None,
            model: None,
            mode: None,
            out: PathBuf::new(),
            data_dir: PathBuf::new(),
            total: Duration::from_secs(1800),
            idle: Duration::from_secs(300),
            grace: Duration::from_secs(3),
            sample: Duration::from_secs(15),
            spin_cpu: 90.0,
            spin: Duration::from_secs(180),
            adapter: None,
            adapter_args: Vec::new(),
        }
    }

    fn set(&mut self, flag: &str, value: &str) -> MainResult<()> {
        match flag {
            "--repo" => self.repo = value.into(),
            "--agent" => self.agent = value.into(),
            "--effort" => self.effort = Some(value.into()),
            "--model" => self.model = Some(value.into()),
            "--mode" => self.mode = Some(value.into()),
            "--out" => self.out = value.into(),
            "--data-dir" => self.data_dir = value.into(),
            "--total-limit-secs" => self.total = seconds(value)?,
            "--idle-limit-secs" => self.idle = seconds(value)?,
            "--cancel-grace-secs" => self.grace = seconds(value)?,
            "--sample-secs" => self.sample = seconds(value)?,
            "--spin-secs" => self.spin = seconds(value)?,
            "--spin-cpu" => self.spin_cpu = value.parse()?,
            "--adapter" => self.adapter = Some(value.into()),
            "--adapter-arg" => self.adapter_args.push(value.into()),
            _ => return Err(format!("unknown flag {flag:?}; see --help").into()),
        }
        Ok(())
    }

    fn validate(&mut self) -> MainResult<()> {
        if self.repo.as_os_str().is_empty() {
            return Err("--repo is required".into());
        }
        if !(0.0..=100.0).contains(&self.spin_cpu) {
            return Err("--spin-cpu must be between 0 and 100".into());
        }
        if self.agent != "codex" && self.agent != "claude" {
            return Err("--agent must be codex or claude".into());
        }
        if let Some(effort) = &self.effort
            && self.session_id.is_none()
            && !["low", "medium", "high"].contains(&effort.as_str())
        {
            return Err("--effort must be low, medium or high".into());
        }
        if self.adapter.is_none() && !self.adapter_args.is_empty() {
            return Err("--adapter-arg requires --adapter".into());
        }
        self.resolve_data_dir()?;
        self.repo = self.repo.canonicalize()?;
        self.brief = self.brief.canonicalize()?;
        if !self.repo.is_dir() || !self.brief.is_file() {
            return Err("--repo must be a directory and brief must be a file".into());
        }
        self.resolve_out()?;
        Ok(())
    }

    fn resolve_out(&mut self) -> MainResult<()> {
        if self.out.as_os_str().is_empty() {
            let Some(parent) = self.brief.parent() else {
                return Err("brief has no parent".into());
            };
            self.out = parent.into();
        }
        if !self.out.is_absolute() {
            self.out = std::env::current_dir()?.join(&self.out);
        }
        Ok(())
    }

    fn resolve_data_dir(&mut self) -> MainResult<()> {
        if self.data_dir.as_os_str().is_empty() {
            let Some(home_directory) = std::env::var_os("HOME") else {
                return Err("HOME is unset; supply --data-dir".into());
            };
            self.data_dir = PathBuf::from(home_directory).join(".local/share/kratt-v5");
        }
        if !self.data_dir.is_absolute() {
            self.data_dir = std::env::current_dir()?.join(&self.data_dir);
        }
        Ok(())
    }

    pub fn version(&self) -> &str {
        if self.adapter.is_some() {
            return "override (unverified)";
        }
        match self.agent.as_str() {
            "claude" => "0.95.0",
            _ => "2.2.2",
        }
    }

    pub fn process(&self, read_only: bool) -> AcpAgent {
        let mut config = match &self.adapter {
            Some(command) => AcpAgentConfig::new(command).args(self.adapter_args.clone()),
            None => AcpAgentConfig::new("npx").args([
                "-y".to_owned(),
                format!("@agentclientprotocol/{}@{}", self.package(), self.version()),
            ]),
        };
        // Explicit sandbox/approval settings; never opt into full access.
        if self.agent == "codex" && self.adapter.is_none() {
            let mode = if read_only {
                "read-only"
            } else {
                "workspace-write"
            };
            let settings = serde_json::json!({"approval_policy":"on-request", "sandbox_mode":mode});
            config = config
                .env("INITIAL_AGENT_MODE", mode)
                .env("CODEX_CONFIG", settings.to_string());
        }
        AcpAgent::new(config)
    }

    fn package(&self) -> &str {
        match self.agent.as_str() {
            "claude" => "claude-agent-acp",
            _ => "codex-acp",
        }
    }
}

fn seconds(value: &str) -> MainResult<Duration> {
    let seconds: u64 = value.parse()?;
    if seconds == 0 || seconds > 86400 * 365 {
        return Err("deadline must be between 1 second and 365 days".into());
    }
    Ok(Duration::from_secs(seconds))
}

#[cfg(test)]
mod sampling_tests {
    #[test]
    fn sampling_defaults_allow_many_observations_before_spinning() {
        let options = super::Options::defaults("brief.md".into());
        assert_eq!(options.sample.as_secs(), 15);
        assert_eq!(options.spin.as_secs(), 180);
        assert!(options.spin >= options.sample * 3);
        assert!(super::FLAGS.contains("interval (default: 15)"));
    }
}

#[cfg(test)]
mod artifact_option_tests {
    use crate::{
        MainResult,
        git::Snapshot,
        policy::Policy,
        status::{State, Status},
    };

    #[test]
    fn relative_output_roots_and_agent_status_metadata_are_preserved() -> MainResult<()> {
        let cwd = std::env::current_dir()?;
        for agent in ["codex", "claude"] {
            let mut options = super::Options::defaults("/briefs/brief.md".into());
            options.agent = agent.into();
            options.adapter = Some("fake-agent".into());
            options.out = "custom/artifacts".into();
            options.resolve_out()?;
            assert_eq!(options.out, cwd.join("custom/artifacts"));
            let before = Snapshot {
                head: Some("head".into()),
                stat: String::new(),
                worktree: String::new(),
            };
            let status = Status::start_at(
                &options,
                before,
                "/data/events.jsonl".into(),
                Policy::default(),
                100,
            );
            assert_eq!(status.agent, agent);
            assert_eq!(status.adapter_version, "override (unverified)");
            assert_eq!(status.state, State::Running);
            assert_eq!(status.started, 100);
            assert!(status.ended.is_none());
        }
        Ok(())
    }
}
