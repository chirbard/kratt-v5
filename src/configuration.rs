use agent_client_protocol::schema::v1::{SessionId, SetSessionConfigOptionRequest};
use agent_client_protocol::{Agent, ConnectionTo};
use serde_json::{Value, json};

use crate::events::Shared;
use crate::{MainResult, cli::Options, events};

pub async fn apply(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    mut config: Value,
    options: &Options,
    shared: &Shared,
) -> MainResult<()> {
    remember(&config, &options.agent, shared)?;
    let mode_supported = has_mode(&config);
    record_mode_support(mode_supported, &options.mode, shared)?;
    for (category, requested) in [
        ("mode", &options.mode),
        ("model", &options.model),
        ("thought_level", &options.effort),
    ] {
        let Some(requested) = requested else {
            continue;
        };
        if category == "mode" && !mode_supported {
            continue;
        }
        let identifier = select_id(&config, category, requested)?;
        let request: SetSessionConfigOptionRequest = serde_json::from_value(json!({
            "sessionId": session, "configId":identifier, "value":requested
        }))?;
        let response = connection.send_request(request).block_task().await?;
        config = serde_json::to_value(response)?;
        remember(&config, &options.agent, shared)?;
        verify(&config, category, requested)?;
    }
    Ok(())
}

pub fn remember(config: &Value, agent: &str, shared: &Shared) -> MainResult<()> {
    if let Some(model) = config["models"]["currentModelId"].as_str() {
        events::lock(shared)?.model = Some(model.into());
    }
    let Some(options) = config["configOptions"].as_array() else {
        return Ok(());
    };
    let mut journal = events::lock(shared)?;
    for option in options {
        let Some(value) = option["currentValue"].as_str() else {
            continue;
        };
        if matches_category(option, "mode") {
            validate_mode(agent, value)?;
            journal.mode = Some(value.into());
        }
        match option["category"].as_str() {
            Some("model") => journal.model = Some(value.into()),
            Some("thought_level") => journal.effort = Some(value.into()),
            _ => {}
        }
    }
    Ok(())
}

fn select_id(config: &Value, category: &str, requested: &str) -> MainResult<String> {
    if let Some(options) = config["configOptions"].as_array() {
        for option in options {
            if matches_category(option, category)
                && contains_value(&option["options"], requested)
                && let Some(identifier) = option["id"].as_str()
            {
                return Ok(identifier.into());
            }
        }
    }
    Err(format!("agent did not advertise {category} value {requested:?}").into())
}

fn contains_value(options: &Value, requested: &str) -> bool {
    if let Some(options) = options.as_array() {
        for option in options {
            if option["value"] == requested || contains_value(&option["options"], requested) {
                return true;
            }
        }
    }
    false
}

fn verify(config: &Value, category: &str, requested: &str) -> MainResult<()> {
    if let Some(options) = config["configOptions"].as_array() {
        for option in options {
            if matches_category(option, category) && option["currentValue"] == requested {
                return Ok(());
            }
        }
    }
    Err(format!("agent did not apply requested {category} {requested:?}").into())
}

pub fn selected_mode(agent: &str, policy: &crate::policy::Policy) -> Option<String> {
    if let Some(mode) = &policy.agent_mode {
        return Some(mode.clone());
    }
    match agent {
        "claude" => Some("default".into()),
        _ => policy.mode(),
    }
}

pub fn effective_mode(
    agent: &str,
    policy: &mut crate::policy::Policy,
    requested: Option<&str>,
) -> Option<String> {
    if let Some(mode) = requested {
        policy.agent_mode = Some(mode.into());
    }
    selected_mode(agent, policy)
}

pub fn validate_mode(agent: &str, mode: &str) -> MainResult<()> {
    let forbidden = match agent {
        "claude" => matches!(mode, "auto" | "bypassPermissions" | "acceptEdits"),
        _ => mode == "agent" || mode == "full-access" || mode.ends_with("-full-access"),
    };
    if forbidden {
        let kind = if agent == "codex" && mode.ends_with("full-access") {
            "full-access mode"
        } else {
            "mode"
        };
        return Err(format!(
            "{kind} {mode:?} is forbidden for {agent} because it lets the agent approve its own actions and bypasses the runner policy"
        ).into());
    }
    Ok(())
}

fn matches_category(option: &Value, category: &str) -> bool {
    option["category"] == category || (category == "mode" && option["id"] == "mode")
}

fn has_mode(config: &Value) -> bool {
    if let Some(options) = config["configOptions"].as_array() {
        for option in options {
            if matches_category(option, "mode") {
                return true;
            }
        }
    }
    false
}

fn record_mode_support(
    supported: bool,
    requested: &Option<String>,
    shared: &Shared,
) -> MainResult<()> {
    let mut journal = events::lock(shared)?;
    journal.mode_supported = Some(supported);
    if let Some(event) = mode_support_event(supported, requested) {
        journal.record(event);
    }
    journal.check()
}

fn mode_support_event(supported: bool, requested: &Option<String>) -> Option<Value> {
    if supported {
        return None;
    }
    Some(json!({
        "type":"configuration", "option":"mode", "supported":false,
        "requested":requested, "detail":"agent did not advertise a mode config option; continuing"
    }))
}

#[cfg(test)]
mod tests {
    use super::{has_mode, remember, select_id, selected_mode, validate_mode, verify};
    use crate::{MainResult, events, policy::Policy};
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn per_agent_modes_keep_policy_decisions_at_the_runner() {
        for (commands, network, writes, codex) in [
            (false, false, true, None),
            (false, false, false, Some("read-only")),
            (true, false, true, Some("workspace-write")),
            (false, true, true, Some("workspace-write")),
            (true, false, false, Some("workspace-write")),
            (false, true, false, Some("workspace-write")),
            (true, true, true, Some("workspace-write")),
        ] {
            let mut policy = Policy {
                allow_network: network,
                ..Policy::default()
            };
            if commands {
                policy.allow_commands.push("git commit".into());
            }
            if !writes {
                policy.allow_write.clear();
            }
            assert_eq!(selected_mode("codex", &policy).as_deref(), codex);
            assert_eq!(selected_mode("claude", &policy).as_deref(), Some("default"));
        }
    }

    #[test]
    fn explicit_policy_and_cli_modes_override_agent_defaults() -> MainResult<()> {
        for (agent, policy_mode, cli_mode) in [
            ("codex", "workspace-write", "read-only"),
            ("claude", "plan", "default"),
        ] {
            let mut policy = Policy {
                agent_mode: Some(policy_mode.into()),
                allow_network: true,
                ..Policy::default()
            };
            assert_eq!(
                super::effective_mode(agent, &mut policy, None).as_deref(),
                Some(policy_mode)
            );
            assert_eq!(
                super::effective_mode(agent, &mut policy, Some(cli_mode)).as_deref(),
                Some(cli_mode)
            );
            assert_eq!(
                serde_json::to_value(&policy)?,
                json!({
                    "allow_commands":[], "allow_write":["."], "allow_network":true, "agent_mode":cli_mode
                })
            );
        }
        Ok(())
    }

    #[test]
    fn forbidden_modes_fail_without_needing_an_advertised_option() -> MainResult<()> {
        for (agent, modes) in [
            (
                "codex",
                vec![
                    "agent",
                    "full-access",
                    "agent-full-access",
                    "other-full-access",
                ],
            ),
            ("claude", vec!["auto", "bypassPermissions", "acceptEdits"]),
        ] {
            for mode in modes {
                let error = validate_mode(agent, mode)
                    .err()
                    .ok_or("unsafe mode accepted")?;
                assert!(error.to_string().contains(mode));
                assert!(
                    error
                        .to_string()
                        .contains("lets the agent approve its own actions")
                );
                assert!(!has_mode(&json!({})));
            }
        }
        Ok(())
    }

    #[test]
    fn advertised_values_and_applied_values_are_both_required() -> MainResult<()> {
        let config = json!({"configOptions":[{
            "id":"mode", "currentValue":"workspace-write",
            "options":[{"options":[{"value":"read-only"}]}]
        }]});
        assert!(has_mode(&config));
        assert_eq!(select_id(&config, "mode", "read-only")?, "mode");
        assert!(select_id(&config, "mode", "unknown").is_err());
        assert!(verify(&config, "mode", "read-only").is_err());
        assert!(verify(&config, "mode", "workspace-write").is_ok());
        assert!(select_id(&json!({}), "mode", "read-only").is_err());
        Ok(())
    }

    #[test]
    fn unsafe_advertised_defaults_fail_and_unknown_defaults_stay_null() -> MainResult<()> {
        let shared = events::Journal::memory(Instant::now());
        for (agent, mode) in [("codex", "agent-full-access"), ("claude", "auto")] {
            let config = json!({"configOptions":[{"id":"mode","currentValue":mode}]});
            assert!(remember(&config, agent, &shared).is_err());
        }
        remember(&json!({}), "codex", &shared)?;
        let journal = events::lock(&shared)?;
        assert!(journal.model.is_none());
        assert!(journal.effort.is_none());
        assert!(journal.mode.is_none());
        Ok(())
    }
}

#[cfg(test)]
mod support_tests {
    use crate::{MainResult, events};
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn missing_mode_records_audit_and_continues_with_unknown_mode() -> MainResult<()> {
        let requested = Some("read-only".into());
        let event = super::mode_support_event(false, &requested).ok_or("missing audit")?;
        assert_missing_mode_audit(&event);
        assert!(super::mode_support_event(true, &requested).is_none());
        let shared = events::Journal::memory(Instant::now());
        super::record_mode_support(false, &requested, &shared)?;
        let journal = events::lock(&shared)?;
        assert_eq!(journal.mode_supported, Some(false));
        assert!(journal.mode.is_none());
        assert!(!super::has_mode(&json!({})));
        Ok(())
    }
    fn assert_missing_mode_audit(event: &serde_json::Value) {
        assert_eq!(event["type"], "configuration");
        assert_eq!(event["option"], "mode");
        assert_eq!(event["supported"], false);
        assert_eq!(event["requested"], "read-only");
        assert!(
            event["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("continuing")
        );
    }
}

#[cfg(test)]
mod advertised_tests {
    use crate::{MainResult, events};
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn safe_advertised_modes_and_model_effort_are_remembered_per_agent() -> MainResult<()> {
        for (agent, mode) in [
            ("codex", "read-only"),
            ("codex", "workspace-write"),
            ("claude", "default"),
        ] {
            let shared = events::Journal::memory(Instant::now());
            super::remember(
                &json!({"configOptions":[
                    {"id":"mode","currentValue":mode},
                    {"id":"model","category":"model","currentValue":"fake-2"},
                    {"id":"effort","category":"thought_level","currentValue":"high"}
                ]}),
                agent,
                &shared,
            )?;
            let journal = events::lock(&shared)?;
            assert_eq!(journal.mode.as_deref(), Some(mode));
            assert_eq!(journal.model.as_deref(), Some("fake-2"));
            assert_eq!(journal.effort.as_deref(), Some("high"));
        }
        Ok(())
    }
}
