use serde_json::json;

use crate::MainResult;
use crate::policy::Policy;

#[test]
fn command_argv_boundaries_are_preserved() -> MainResult<()> {
    let repo = tempfile::tempdir()?;
    let policy = Policy {
        allow_commands: vec!["git commit".into()],
        ..Policy::default()
    };
    let tool = json!({"kind":"execute", "rawInput":{"command":["git commit", "-m", "proof"]}});
    assert!(!policy.decide(&tool, repo.path()).allowed);
    Ok(())
}

#[test]
fn command_permission_does_not_imply_network_permission() -> MainResult<()> {
    let repo = tempfile::tempdir()?;
    let policy = Policy {
        allow_commands: vec!["git commit".into()],
        ..Policy::default()
    };
    let tool = json!({"kind":"execute", "rawInput":{"command":"git commit", "url":"https://example.invalid"}});
    assert!(!policy.decide(&tool, repo.path()).allowed);
    Ok(())
}

#[test]
fn explicit_write_roots_confine_new_descendants() -> MainResult<()> {
    let repo = tempfile::tempdir()?;
    let policy = Policy {
        allow_write: vec!["src".into()],
        ..Policy::default()
    };
    let inside = json!({"kind":"edit", "locations":[{"path":"src/new/file.rs"}]});
    let outside = json!({"kind":"edit", "locations":[{"path":"src-sibling/file.rs"}]});
    assert!(policy.decide(&inside, repo.path()).allowed);
    assert!(!policy.decide(&outside, repo.path()).allowed);
    Ok(())
}
