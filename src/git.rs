use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::MainResult;

#[derive(Deserialize, Serialize)]
pub struct Snapshot {
    pub head: Option<String>,
    pub stat: String,
    pub worktree: String,
}

pub fn snapshot(repo: &Path) -> MainResult<Snapshot> {
    command(repo, &["rev-parse", "--show-toplevel"])?;
    let head = match command(repo, &["rev-parse", "--verify", "HEAD"]) {
        Ok(head) => Some(head.trim().into()),
        Err(_) => None,
    };
    let stat = match &head {
        Some(_) => command(repo, &["diff", "--stat", "HEAD"])?,
        None => command(repo, &["diff", "--stat", "--cached"])?,
    };
    Ok(Snapshot {
        head,
        stat,
        worktree: command(repo, &["status", "--short", "--untracked-files=all"])?,
    })
}

pub fn committed(repo: &Path, before: &Snapshot, after: &Snapshot) -> MainResult<String> {
    match (&before.head, &after.head) {
        (Some(before), Some(after)) => command(repo, &["diff", "--stat", before, after]),
        (None, Some(after)) => command(repo, &["show", "--format=", "--stat", after]),
        _ => Ok(String::new()),
    }
}

fn command(repo: &Path, arguments: &[&str]) -> MainResult<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
