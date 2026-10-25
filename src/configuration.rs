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
    remember(&config, shared)?;
    for (category, requested) in [
        ("model", &options.model),
        ("thought_level", &options.effort),
    ] {
        let Some(requested) = requested else {
            continue;
        };
        let identifier = select_id(&config, category, requested)?;
        let request: SetSessionConfigOptionRequest = serde_json::from_value(json!({
            "sessionId": session, "configId":identifier, "value":requested
        }))?;
        let response = connection.send_request(request).block_task().await?;
        config = serde_json::to_value(response)?;
        remember(&config, shared)?;
        verify(&config, category, requested)?;
    }
    Ok(())
}

pub fn remember(config: &Value, shared: &Shared) -> MainResult<()> {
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
            if option["category"] == category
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
            if option["category"] == category && option["currentValue"] == requested {
                return Ok(());
            }
        }
    }
    Err(format!("agent did not apply requested {category} {requested:?}").into())
}
