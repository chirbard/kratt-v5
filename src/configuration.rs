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
    record_mode_support(mode_supported, options, shared)?;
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

fn record_mode_support(supported: bool, options: &Options, shared: &Shared) -> MainResult<()> {
    let mut journal = events::lock(shared)?;
    journal.mode_supported = Some(supported);
    if !supported {
        journal.record(json!({
            "type":"configuration", "option":"mode", "supported":false,
            "requested":options.mode, "detail":"agent did not advertise a mode config option; continuing"
        }));
    }
    journal.check()
}
