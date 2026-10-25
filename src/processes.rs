use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::MainResult;

#[cfg(target_os = "macos")]
mod macos; // In-process libproc snapshots and interval CPU accounting

#[cfg(target_os = "macos")]
pub use macos::snapshot;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub cpu_percent: f32,
    pub rss_kb: u64,
    pub started: String,
    pub command: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Spinning {
    pub pid: u32,
    pub command: String,
    pub cpu_percent: f32,
    pub seconds: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ResourceStatus {
    pub peak_cpu_percent: f32,
    pub peak_rss_mb: f32,
    pub spinning: Vec<Spinning>,
    pub reaped: Vec<Reaped>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Reaped {
    pub pid: u32,
    pub command: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PidRecord {
    pub pid: u32,
    pub started: String,
    pub command: String,
}

#[derive(Default)]
pub struct Tracker {
    root: u32,
    root_started: Option<String>,
    known: HashMap<(u32, String), ProcInfo>,
    high_since: HashMap<(u32, String), Instant>,
    spinning: HashSet<(u32, String)>,
    pub resources: ResourceStatus,
}

pub struct SampleConfig {
    pub now: Instant,
    pub quiet_since: Instant,
    pub threshold: Duration,
    pub cpu_limit: f32,
}

impl Tracker {
    pub fn new(root: u32) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }

    pub fn sample(&mut self, table: &[ProcInfo], config: SampleConfig) -> &[Spinning] {
        let before = self.resources.spinning.len();
        self.remember_descendants(table);
        self.sample_known(table, config);
        self.peaks(table);
        &self.resources.spinning[before..]
    }

    pub fn attach_adapter(&mut self, runner: u32, table: &[ProcInfo]) {
        if self.root != 0 {
            return;
        }
        for process in table {
            if process.ppid == runner {
                self.root = process.pid;
                self.root_started = Some(process.started.clone());
                self.known
                    .insert((process.pid, process.started.clone()), process.clone());
                return;
            }
        }
    }

    pub fn remember_descendants(&mut self, table: &[ProcInfo]) {
        let mut root_alive = false;
        for process in table {
            if process.pid == self.root {
                if self.root_started.is_none() {
                    self.root_started = Some(process.started.clone());
                }
                root_alive = self.root_started.as_ref() == Some(&process.started);
            }
        }
        if !root_alive {
            return;
        }
        for process in descendants(self.root, table) {
            let key = (process.pid, process.started.clone());
            self.known.insert(key, process);
        }
    }

    fn sample_known(&mut self, table: &[ProcInfo], config: SampleConfig) {
        for process in table {
            let key = (process.pid, process.started.clone());
            if !self.known.contains_key(&key) {
                continue;
            }
            self.known.insert(key.clone(), process.clone());
            let since = self.high_since.entry(key.clone()).or_insert(config.now);
            if process.cpu_percent >= config.cpu_limit {
                if config.now.duration_since(*since) >= config.threshold
                    && config.now.duration_since(config.quiet_since) >= config.threshold
                    && self.spinning.insert(key)
                {
                    let seconds = config.now.duration_since(*since).as_secs();
                    self.resources.spinning.push(Spinning {
                        pid: process.pid,
                        command: process.command.clone(),
                        cpu_percent: process.cpu_percent,
                        seconds,
                    });
                }
            } else {
                self.high_since.remove(&key);
            }
        }
    }

    fn peaks(&mut self, table: &[ProcInfo]) {
        let mut cpu = 0.0;
        let mut rss = 0u64;
        for process in table {
            if self
                .known
                .contains_key(&(process.pid, process.started.clone()))
            {
                cpu += process.cpu_percent;
                rss += process.rss_kb;
            }
        }
        self.resources.peak_cpu_percent = self.resources.peak_cpu_percent.max(cpu);
        self.resources.peak_rss_mb = self.resources.peak_rss_mb.max(rss as f32 / 1024.0);
    }

    pub fn records(&self) -> Vec<PidRecord> {
        let mut values = Vec::new();
        for process in self.known.values() {
            values.push(PidRecord {
                pid: process.pid,
                started: process.started.clone(),
                command: process.command.clone(),
            });
        }
        values
    }

    pub fn alive(&self, table: &[ProcInfo]) -> Vec<ProcInfo> {
        let mut values = Vec::new();
        for process in table {
            if self
                .known
                .contains_key(&(process.pid, process.started.clone()))
            {
                values.push(process.clone());
            }
        }
        values
    }
}

#[cfg(not(target_os = "macos"))]
pub fn snapshot() -> MainResult<Vec<ProcInfo>> {
    let child = Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,pcpu=,rss=,lstart=,command="])
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let helper_pid = child.id();
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err("ps process snapshot failed".into());
    }
    let mut table = parse(&String::from_utf8_lossy(&output.stdout))?;
    table.retain(|process| process.pid != helper_pid);
    Ok(table)
}

#[cfg(any(not(target_os = "macos"), test))]
fn parse(text: &str) -> MainResult<Vec<ProcInfo>> {
    let mut values = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 11 {
            continue;
        }
        let pid = fields[0].parse()?;
        let ppid = fields[1].parse()?;
        let pgid = fields[2].parse()?;
        let cpu_percent = fields[3].parse()?;
        let rss_kb = fields[4].parse()?;
        let started = fields[5..10].join(" ");
        let command = fields[10..].join(" ");
        values.push(ProcInfo {
            pid,
            ppid,
            pgid,
            cpu_percent,
            rss_kb,
            started,
            command,
        });
    }
    Ok(values)
}

pub fn descendants(root_pid: u32, table: &[ProcInfo]) -> Vec<ProcInfo> {
    let mut ids = HashSet::new();
    ids.insert(root_pid);
    let mut result = Vec::new();
    loop {
        let before = ids.len();
        for process in table {
            if ids.contains(&process.ppid) && ids.insert(process.pid) {
                result.push(process.clone());
            }
        }
        if before == ids.len() {
            break;
        }
    }
    result
}

pub fn write_pids(path: &Path, tracker: &Tracker) -> MainResult<()> {
    let records = tracker.records();
    fs::write(path, serde_json::to_vec_pretty(&records)?)?;
    Ok(())
}

pub fn reap(tracker: &mut Tracker, grace: Duration) -> MainResult<()> {
    let table = snapshot()?;
    tracker.remember_descendants(&table);
    let alive = tracker.alive(&table);
    if alive.is_empty() {
        return Ok(());
    }
    for process in &alive {
        signal(process, "TERM")?;
    }
    for process in &alive {
        tracker.resources.reaped.push(Reaped {
            pid: process.pid,
            command: process.command.clone(),
        });
    }
    thread::sleep(grace);
    let remaining = tracker.alive(&snapshot()?);
    for process in remaining {
        signal(&process, "KILL")?;
    }
    Ok(())
}

fn signal(process: &ProcInfo, signal: &str) -> MainResult<()> {
    if !is_alive(process, &snapshot()?) {
        return Ok(());
    }
    let pid = process.pid;
    let status = Command::new("kill")
        .args([format!("-{signal}"), pid.to_string()])
        .status()?;
    if !status.success() && is_alive(process, &snapshot()?) {
        return Err(format!("failed to send {signal} to tracked pid {pid}").into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct DoctorRecord {
    pid: u32,
    started: String,
    #[serde(rename = "command")]
    _command: String,
}

pub fn doctor(arguments: &[String]) -> MainResult<()> {
    let mut data_dir = default_data_dir()?;
    let mut kill = false;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--data-dir" if index + 1 < arguments.len() => {
                data_dir = PathBuf::from(&arguments[index + 1]);
                index += 1;
            }
            "--kill" => kill = true,
            flag => return Err(format!("unknown doctor argument {flag:?}").into()),
        }
        index += 1;
    }
    doctor_dir(&data_dir, kill, Duration::from_secs(3))
}

fn doctor_dir(data_dir: &Path, kill: bool, grace: Duration) -> MainResult<()> {
    let table = snapshot()?;
    let runs = data_dir.join("runs");
    if !runs.exists() {
        return Ok(());
    }
    let found = matching_processes(&runs, &table)?;
    if kill && !found.is_empty() {
        for process in &found {
            signal(process, "TERM")?;
        }
        thread::sleep(grace);
        let current = snapshot()?;
        for process in found {
            if is_alive(&process, &current) {
                signal(&process, "KILL")?;
            }
            println!("killed pid {}: {}", process.pid, process.command);
        }
    }
    Ok(())
}

fn matching_processes(runs: &Path, table: &[ProcInfo]) -> MainResult<Vec<ProcInfo>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(runs)? {
        let entry = entry?;
        let path = entry.path().join("pids.json");
        if !path.is_file() {
            continue;
        }
        let records: Vec<DoctorRecord> = serde_json::from_slice(&fs::read(path)?)?;
        for record in records {
            add_match(&entry, &record, table, &mut found);
        }
    }
    Ok(found)
}

fn add_match(
    entry: &fs::DirEntry,
    record: &DoctorRecord,
    table: &[ProcInfo],
    found: &mut Vec<ProcInfo>,
) {
    for process in table {
        if process.pid == record.pid && process.started == record.started {
            println!(
                "{} pid {} cpu {:.1}% age {}s: {}",
                entry.file_name().to_string_lossy(),
                process.pid,
                process.cpu_percent,
                age(&process.started),
                process.command
            );
            found.push(process.clone());
        }
    }
}

fn is_alive(process: &ProcInfo, table: &[ProcInfo]) -> bool {
    for item in table {
        if item.pid == process.pid && item.started == process.started {
            return true;
        }
    }
    false
}

fn age(started: &str) -> u64 {
    let parsed = Command::new("date")
        .args(["-j", "-f", "%a %b %e %T %Y", started, "+%s"])
        .output();
    if let Ok(output) = parsed
        && let Ok(text) = String::from_utf8(output.stdout)
        && let Ok(seconds) = text.trim().parse::<u64>()
    {
        return SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .saturating_sub(seconds);
    }
    0
}

fn default_data_dir() -> MainResult<PathBuf> {
    let Some(home) = std::env::var_os("HOME") else {
        return Err("HOME is unset; supply --data-dir".into());
    };
    Ok(PathBuf::from(home).join(".local/share/kratt-v5"))
}

#[cfg(test)]
mod tests {
    use super::{ProcInfo, SampleConfig, Tracker, descendants, parse};
    use std::time::{Duration, Instant};

    #[test]
    fn parses_fixed_ps_rows() -> crate::MainResult<()> {
        let rows = parse(
            " 1 0 1 0.0 100 Mon Oct 12 12:00:00 2026 launchd\n2 1 1 2.5 200 Mon Oct 12 12:01:00 2026 child --flag",
        )?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].command, "child --flag");
        assert_eq!(rows[0].started, "Mon Oct 12 12:00:00 2026");
        Ok(())
    }

    #[test]
    fn finds_descendants_and_remembers_reparented_children() {
        let table = vec![
            proc(1, 0, 0, "root"),
            proc(2, 1, 96, "child"),
            proc(3, 2, 96, "grandchild"),
        ];
        assert_eq!(descendants(1, &table).len(), 2);
        let mut tracker = Tracker::new(1);
        let now = Instant::now();
        tracker.sample(
            &table,
            SampleConfig {
                now,
                quiet_since: now,
                threshold: Duration::from_secs(1),
                cpu_limit: 90.0,
            },
        );
        let reparented = vec![
            proc(1, 0, 0, "root"),
            proc(2, 1, 96, "child"),
            ProcInfo {
                ppid: 1,
                ..proc(3, 3, 96, "grandchild")
            },
        ];
        tracker.sample(
            &reparented,
            SampleConfig {
                now: now + Duration::from_secs(2),
                quiet_since: now,
                threshold: Duration::from_secs(1),
                cpu_limit: 90.0,
            },
        );
        assert_eq!(tracker.records().len(), 2);
        assert_eq!(tracker.resources.spinning.len(), 2);
    }

    #[test]
    fn reused_pid_with_new_start_is_not_alive() {
        let mut tracker = Tracker::new(1);
        let now = Instant::now();
        tracker.sample(
            &[proc(1, 0, 0, "root"), proc(2, 1, 0, "old")],
            SampleConfig {
                now,
                quiet_since: now,
                threshold: Duration::from_secs(9),
                cpu_limit: 90.0,
            },
        );
        let reused = ProcInfo {
            started: "different start".into(),
            ..proc(2, 1, 0, "new")
        };
        assert!(tracker.alive(&[reused]).is_empty());
    }

    #[test]
    fn adapter_identity_excludes_siblings_and_reused_root() {
        let mut tracker = Tracker::new(0);
        let table = vec![proc(10, 9, 0, "adapter"), proc(11, 10, 0, "child")];
        tracker.attach_adapter(9, &table);
        tracker.remember_descendants(&table);
        let mut reused = proc(10, 9, 0, "replacement");
        reused.started = "different start".into();
        tracker.remember_descendants(&[
            reused,
            proc(12, 10, 0, "unrelated"),
            proc(13, 9, 0, "sibling"),
        ]);
        assert_eq!(tracker.records().len(), 2);
        let orphan = proc(11, 1, 0, "child");
        assert_eq!(tracker.alive(&[orphan]).len(), 1);
    }

    fn proc(pid: u32, ppid: u32, cpu: u32, command: &str) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            pgid: pid,
            cpu_percent: cpu as f32,
            rss_kb: 100,
            started: format!("Mon Oct 12 12:00:{pid:02} 2026"),
            command: command.into(),
        }
    }
}

#[cfg(test)]
mod sample_tests {
    use super::{ProcInfo, SampleConfig, Tracker};
    use std::time::{Duration, Instant};

    fn process(pid: u32, ppid: u32, cpu: f32) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            pgid: pid,
            cpu_percent: cpu,
            rss_kb: 2048,
            started: format!("identity-{pid}"),
            command: format!("process-{pid}"),
        }
    }

    fn sample(tracker: &mut Tracker, table: &[ProcInfo], start: Instant, elapsed: u64, quiet: u64) {
        tracker.sample(
            table,
            SampleConfig {
                now: start + Duration::from_secs(elapsed),
                quiet_since: start + Duration::from_secs(quiet),
                threshold: Duration::from_secs(200),
                cpu_limit: 90.0,
            },
        );
    }

    #[test]
    fn spinning_uses_supplied_samples_elapsed_time_and_quiet_period() {
        let start = Instant::now();
        let mut tracker = Tracker::new(1);
        let table = [
            process(1, 0, 0.0),
            process(2, 1, 96.0),
            process(3, 2, 95.0),
            process(4, 0, 100.0),
        ];
        sample(&mut tracker, &table, start, 0, 0);
        sample(&mut tracker, &table, start, 199, 0);
        assert!(tracker.resources.spinning.is_empty());
        sample(&mut tracker, &table, start, 200, 1);
        assert!(tracker.resources.spinning.is_empty());
        sample(&mut tracker, &table, start, 201, 1);
        assert_first_spinning_report(&tracker);
        sample(&mut tracker, &table, start, 400, 1);
        assert_eq!(tracker.resources.spinning.len(), 2);
        assert_eq!(tracker.resources.peak_cpu_percent, 191.0);
        assert_eq!(tracker.resources.peak_rss_mb, 4.0);
    }

    fn assert_first_spinning_report(tracker: &Tracker) {
        assert_eq!(tracker.resources.spinning.len(), 2);
        assert_eq!(tracker.resources.spinning[0].pid, 2);
        assert_eq!(tracker.resources.spinning[0].cpu_percent, 96.0);
        assert_eq!(tracker.resources.spinning[0].seconds, 201);
    }

    fn sample_child(tracker: &mut Tracker, start: Instant, elapsed: u64, cpu: f32) {
        sample(
            tracker,
            &[process(1, 0, 0.0), process(2, 1, cpu)],
            start,
            elapsed,
            0,
        );
    }

    #[test]
    fn low_cpu_resets_the_window_and_pid_reuse_does_not_inherit_spinning() {
        let start = Instant::now();
        let mut tracker = Tracker::new(1);
        sample_child(&mut tracker, start, 0, 96.0);
        sample_child(&mut tracker, start, 199, 89.0);
        sample_child(&mut tracker, start, 200, 96.0);
        sample_child(&mut tracker, start, 399, 96.0);
        assert!(tracker.resources.spinning.is_empty());
        let mut reused = process(2, 1, 99.0);
        reused.started = "new identity".into();
        sample(
            &mut tracker,
            &[process(1, 0, 0.0), reused.clone()],
            start,
            400,
            0,
        );
        assert!(tracker.resources.spinning.is_empty());
        sample(&mut tracker, &[process(1, 0, 0.0), reused], start, 600, 0);
        assert_eq!(tracker.resources.spinning.len(), 1);
        assert_eq!(tracker.resources.spinning[0].seconds, 200);
    }

    #[test]
    fn reap_selection_keeps_detached_orphans_and_excludes_untracked_or_reused_pids() {
        let mut tracker = Tracker::new(1);
        tracker.remember_descendants(&[process(1, 0, 0.0), process(2, 1, 0.0), process(3, 2, 0.0)]);
        let mut reused = process(2, 1, 0.0);
        reused.started = "new identity".into();
        let current = [reused, process(3, 1, 0.0), process(4, 0, 0.0)];
        let selected = tracker.alive(&current);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].pid, 3);
        assert_eq!(selected[0].pgid, 3);
        assert_eq!(tracker.records().len(), 2);
        assert!(tracker.alive(&[]).is_empty());
    }
}
