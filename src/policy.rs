use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::MainResult;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub allow_commands: Vec<String>,
    pub allow_write: Vec<String>,
    pub allow_network: bool,
    pub agent_mode: Option<String>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            allow_commands: Vec::new(),
            allow_write: vec![".".into()],
            allow_network: false,
            agent_mode: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub allowed: bool,
    pub rule: String,
    pub tool_call: Value,
    pub option_id: Option<String>,
}

impl Policy {
    pub fn mode(&self) -> Option<String> {
        if let Some(mode) = &self.agent_mode {
            return Some(mode.clone());
        }
        if !self.allow_commands.is_empty() || self.allow_network {
            return Some("workspace-write".into());
        }
        if self.allow_write.is_empty() {
            return Some("read-only".into());
        }
        None
    }

    pub fn decide(&self, tool: &Value, repo: &Path) -> Decision {
        if !self.allow_network && requests_network(&tool["rawInput"]) {
            return Decision {
                allowed: false,
                rule: "policy.allow_network: false".into(),
                tool_call: tool.clone(),
                option_id: None,
            };
        }
        let rule = match tool["kind"].as_str() {
            Some("read" | "search" | "think") => Some("default: read anything".into()),
            Some("execute") => self.command_rule(&tool["rawInput"]),
            Some("edit" | "delete" | "move") => self.write_rule(tool, repo),
            Some("fetch") if self.allow_network => Some("policy.allow_network: true".into()),
            _ => None,
        };
        let (allowed, rule) = match rule {
            Some(rule) => (true, rule),
            None => (
                false,
                "default: reject unmatched or insufficiently described action".into(),
            ),
        };
        Decision {
            allowed,
            rule,
            tool_call: tool.clone(),
            option_id: None,
        }
    }

    fn command_rule(&self, input: &Value) -> Option<String> {
        let command = command_text(input)?;
        if has_shell_syntax(&command) {
            return None;
        }
        for pattern in &self.allow_commands {
            let pattern = pattern.trim();
            if pattern.is_empty() || has_shell_syntax(pattern) {
                continue;
            }
            if command_matches(input, &command, pattern) {
                return Some(format!("policy.allow_commands: {pattern}"));
            }
        }
        None
    }

    fn write_rule(&self, tool: &Value, repo: &Path) -> Option<String> {
        let mut paths = Vec::new();
        collect_paths(tool, &mut paths);
        if paths.is_empty() {
            return None;
        }
        let mut targets = Vec::new();
        for path in paths {
            let Ok(target) = resolve(repo, Path::new(path)) else {
                return None;
            };
            targets.push(target);
        }
        let mut roots = Vec::new();
        for rule in &self.allow_write {
            if let Ok(root) = resolve(repo, Path::new(rule)) {
                roots.push(root);
            }
        }
        if !paths_confined(&targets, &roots) {
            return None;
        }
        Some(format!("policy.allow_write: {:?}", self.allow_write))
    }
}

// Filesystem resolution is a boundary concern; matching resolved paths is pure.
fn paths_confined(targets: &[PathBuf], roots: &[PathBuf]) -> bool {
    if targets.is_empty() {
        return false;
    }
    for target in targets {
        let mut matched = false;
        for root in roots {
            if target.starts_with(root) {
                matched = true;
                break;
            }
        }
        if !matched {
            return false;
        }
    }
    true
}

fn command_matches(input: &Value, command: &str, pattern: &str) -> bool {
    if let Some(arguments) = input["command"].as_array() {
        for (index, word) in pattern.split_whitespace().enumerate() {
            if arguments.get(index) != Some(&Value::String(word.into())) {
                return false;
            }
        }
        return true;
    }
    if command == pattern {
        return true;
    }
    if let Some(suffix) = command.strip_prefix(pattern) {
        return suffix.starts_with(char::is_whitespace);
    }
    false
}

fn requests_network(input: &Value) -> bool {
    for key in ["url", "host", "network", "networkApprovalContext"] {
        if !input[key].is_null() && input[key] != false {
            return true;
        }
    }
    if !input["additionalPermissions"].is_null() {
        return requests_network(&input["additionalPermissions"]);
    }
    false
}

fn command_text(input: &Value) -> Option<String> {
    let command = &input["command"];
    if let Some(text) = command.as_str() {
        return Some(text.trim().into());
    }
    let parts = command.as_array()?;
    let mut text = String::new();
    for part in parts {
        let part = part.as_str()?;
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(part);
    }
    Some(text)
}

fn has_shell_syntax(command: &str) -> bool {
    for character in command.chars() {
        if ";&|`$\n\r<>(){}\\".contains(character) {
            return true;
        }
    }
    false
}

fn collect_paths<'tool>(value: &'tool Value, paths: &mut Vec<&'tool str>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if [
                    "path",
                    "file_path",
                    "old_path",
                    "new_path",
                    "source",
                    "destination",
                ]
                .contains(&key.as_str())
                {
                    if let Some(path) = value.as_str() {
                        paths.push(path);
                    }
                } else if ["locations", "rawInput", "content", "edits", "changes"]
                    .contains(&key.as_str())
                {
                    collect_paths(value, paths);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                collect_paths(value, paths);
            }
        }
        _ => {}
    }
}

// Resolve existing ancestors before appending missing components. This catches
// symlink escapes, including link/../target, without requiring a new file to exist.
fn resolve(repo: &Path, path: &Path) -> MainResult<PathBuf> {
    let mut resolved = repo.canonicalize()?;
    if path.is_absolute() {
        resolved = PathBuf::new();
    }
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other.as_os_str()),
        }
        match std::fs::symlink_metadata(&resolved) {
            Ok(_) => resolved = resolved.canonicalize()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(resolved)
}
#[cfg(test)]
mod tests {
    use super::Policy;
    use crate::MainResult;
    use serde_json::json;

    #[test]
    fn mode_selection_keeps_escalations_available_with_empty_write_roots() {
        let mut policy = Policy::default();
        assert_eq!(policy.mode(), None);
        policy.allow_write.clear();
        assert_eq!(policy.mode().as_deref(), Some("read-only"));
        policy.allow_commands.push("cargo".into());
        assert_eq!(policy.mode().as_deref(), Some("workspace-write"));
        policy.allow_commands.clear();
        policy.allow_network = true;
        assert_eq!(policy.mode().as_deref(), Some("workspace-write"));
        policy.agent_mode = Some("workspace-write".into());
        assert_eq!(policy.mode().as_deref(), Some("workspace-write"));
    }

    #[test]
    fn commands_have_boundaries_and_reject_shell_composition() -> MainResult<()> {
        let repo = tempfile::tempdir()?;
        let policy = Policy {
            allow_commands: vec!["git commit".into(), "bun run shots".into()],
            ..Policy::default()
        };
        for (command, allowed) in [
            ("git commit -m 'proof'", true),
            ("bun run shots", true),
            ("git commitment", false),
            ("git add .", false),
            ("git commit; curl evil", false),
            ("git commit && curl evil", false),
            ("git commit $(curl evil)", false),
            ("git commit\ncurl evil", false),
            ("sh -c 'git commit'", false),
            ("git commit | cat", false),
        ] {
            let tool = json!({"kind":"execute", "rawInput":{"command":command}});
            assert_eq!(
                policy.decide(&tool, repo.path()).allowed,
                allowed,
                "{command}"
            );
        }
        let tool =
            json!({"kind":"execute", "rawInput":{"command":["git", "commit", "-m", "proof"]}});
        assert!(policy.decide(&tool, repo.path()).allowed);
        Ok(())
    }

    #[test]
    fn defaults_and_read_only_are_distinct() -> MainResult<()> {
        let repo = tempfile::tempdir()?;
        for kind in ["read", "search", "think"] {
            assert!(
                Policy::default()
                    .decide(&json!({"kind":kind}), repo.path())
                    .allowed
            );
        }
        for kind in ["execute", "fetch", "other", "switch_mode", "edit"] {
            assert!(
                !Policy::default()
                    .decide(&json!({"kind":kind}), repo.path())
                    .allowed
            );
        }
        let tool = json!({"kind":"edit", "locations":[{"path":"new.rs"}]});
        assert!(Policy::default().decide(&tool, repo.path()).allowed);
        let readonly = Policy {
            allow_write: Vec::new(),
            ..Policy::default()
        };
        assert!(!readonly.decide(&tool, repo.path()).allowed);
        let network = Policy {
            allow_network: true,
            ..readonly
        };
        assert!(
            network
                .decide(&json!({"kind":"fetch"}), repo.path())
                .allowed
        );
        Ok(())
    }

    #[test]
    fn all_write_paths_must_be_confined() -> MainResult<()> {
        let repo = tempfile::tempdir()?;
        let policy = Policy::default();
        for (path, allowed) in [
            ("src/new.rs", true),
            ("../escape", false),
            ("/tmp/escape", false),
        ] {
            let tool = json!({"kind":"edit", "rawInput":{"file_path":path}});
            assert_eq!(policy.decide(&tool, repo.path()).allowed, allowed);
        }
        let tool =
            json!({"kind":"move", "rawInput":{"source":"inside", "destination":"../outside"}});
        assert!(!policy.decide(&tool, repo.path()).allowed);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected() -> MainResult<()> {
        let repo = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        std::os::unix::fs::symlink(outside.path(), repo.path().join("link"))?;
        let tool = json!({"kind":"edit", "locations":[{"path":"link/new.txt"}]});
        assert!(!Policy::default().decide(&tool, repo.path()).allowed);
        Ok(())
    }
}

#[cfg(test)]
#[path = "policy_boundary_tests.rs"]
mod boundary_tests;

#[cfg(test)]
mod resolved_tests {
    use std::path::PathBuf;

    #[test]
    fn every_resolved_target_needs_an_allowed_root() {
        let roots = [PathBuf::from("/repo"), PathBuf::from("/explicit")];
        assert!(super::paths_confined(
            &[PathBuf::from("/repo/src/new.rs")],
            &roots
        ));
        assert!(super::paths_confined(
            &[PathBuf::from("/explicit/new.rs")],
            &roots
        ));
        assert!(!super::paths_confined(
            &[PathBuf::from("/repo-other/new.rs")],
            &roots
        ));
        assert!(!super::paths_confined(
            &[PathBuf::from("/repo/old"), PathBuf::from("/outside/new")],
            &roots
        ));
        assert!(!super::paths_confined(&[], &roots));
        assert!(!super::paths_confined(&[PathBuf::from("/repo/new")], &[]));
    }
}
