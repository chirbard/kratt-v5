use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use agent_client_protocol::LineDirection;
use agent_client_protocol::schema::v1::SessionId;
use serde_json::{Value, json};

use crate::MainResult;
use crate::policy::Decision;

pub type Shared = Arc<Mutex<Journal>>;

pub struct Journal {
    file: File,
    pub last_update: Instant,
    pub text: String,
    pub message_open: bool,
    pub tools: HashMap<String, Value>,
    pub decisions: Vec<Decision>,
    pub session: Option<SessionId>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub mode_supported: Option<bool>,
    pub cancelling: bool,
    pub termination: Option<(crate::status::State, String)>,
    pub completion_reason: Option<String>,
    pub error: Option<String>,
}

impl Journal {
    pub fn open(path: &Path) -> MainResult<Shared> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)?;
        Ok(Arc::new(Mutex::new(Self {
            file,
            last_update: Instant::now(),
            text: String::new(),
            message_open: false,
            tools: HashMap::new(),
            decisions: Vec::new(),
            session: None,
            model: None,
            effort: None,
            mode: None,
            mode_supported: None,
            cancelling: false,
            termination: None,
            completion_reason: None,
            error: None,
        })))
    }

    pub fn wire(&mut self, line: &str, direction: LineDirection) {
        let direction = match direction {
            LineDirection::Stdin => "to_agent",
            LineDirection::Stdout => "from_agent",
            LineDirection::Stderr => "stderr",
        };
        let message = match serde_json::from_str::<Value>(line) {
            Ok(value) => value,
            Err(_) => Value::Null,
        };
        self.record(json!({"type":"wire", "direction":direction, "raw":line, "message":message}));
    }

    pub fn record(&mut self, mut event: Value) {
        event["time_unix_ms"] = json!(now());
        let result = self.write(&event);
        if let Err(error) = result {
            self.error = Some(error.to_string());
        }
    }

    fn write(&mut self, event: &Value) -> MainResult<()> {
        serde_json::to_writer(&mut self.file, event)?;
        self.file.write_all(b"\n")?;
        self.file.flush()?;
        Ok(())
    }

    pub fn check(&self) -> MainResult<()> {
        if let Some(error) = &self.error {
            return Err(format!("event log failed: {error}").into());
        }
        Ok(())
    }

    pub fn merge_tool(&mut self, update: &Value) -> Value {
        let Some(identifier) = update["toolCallId"].as_str() else {
            return update.clone();
        };
        let cached = self
            .tools
            .entry(identifier.to_owned())
            .or_insert_with(|| json!({}));
        if let Some(fields) = update.as_object() {
            for (key, value) in fields {
                if !value.is_null() {
                    cached[key] = value.clone();
                }
            }
        }
        cached.clone()
    }
}

pub fn now() -> u128 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis(),
        Err(_) => 0,
    }
}

pub fn lock(shared: &Shared) -> MainResult<std::sync::MutexGuard<'_, Journal>> {
    match shared.lock() {
        Ok(journal) => Ok(journal),
        Err(_) => Err("runner journal lock poisoned".into()),
    }
}
