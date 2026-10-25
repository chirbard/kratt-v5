use std::collections::{HashMap, HashSet};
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
    file: Option<File>,
    pub last_update: Instant,
    pub text: String,
    pub message_open: bool,
    pub replaying: bool,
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
    pub final_process_table: Vec<crate::processes::ProcInfo>,
    pub usage: Usage,
    pub quota: Value,
    pub pending_prompts: HashSet<String>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub total: u64,
    pub input: u64,
    pub cached_read: u64,
    pub output: u64,
    pub thought: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Self) {
        self.total += other.total;
        self.input += other.input;
        self.cached_read += other.cached_read;
        self.output += other.output;
        self.thought += other.thought;
    }
}

impl Journal {
    pub fn open(path: &Path) -> MainResult<Shared> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)?;
        Ok(Self::new(Some(file), Usage::default(), Instant::now()))
    }

    pub fn append(path: &Path, usage: Usage) -> MainResult<Shared> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self::new(Some(file), usage, Instant::now()))
    }

    fn new(file: Option<File>, usage: Usage, now: Instant) -> Shared {
        Arc::new(Mutex::new(Self {
            file,
            last_update: now,
            text: String::new(),
            message_open: false,
            replaying: false,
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
            final_process_table: Vec::new(),
            usage,
            quota: Value::Null,
            pending_prompts: HashSet::new(),
        }))
    }

    #[cfg(test)]
    pub(crate) fn memory(now: Instant) -> Shared {
        Self::new(None, Usage::default(), now)
    }

    pub fn wire(&mut self, line: &str, direction: LineDirection) {
        let incoming = matches!(direction, LineDirection::Stdout);
        let outgoing = matches!(direction, LineDirection::Stdin);
        let direction = match direction {
            LineDirection::Stdin => "to_agent",
            LineDirection::Stdout => "from_agent",
            LineDirection::Stderr => "stderr",
        };
        let message = match serde_json::from_str::<Value>(line) {
            Ok(value) => value,
            Err(_) => Value::Null,
        };
        if outgoing && message["method"] == "session/prompt" {
            let key = id_key(&message["id"]);
            if let Some(key) = key {
                self.pending_prompts.insert(key);
            }
        }
        if incoming {
            self.prompt_result(&message);
        }
        self.record(json!({"type":"wire", "direction":direction, "raw":line, "message":message}));
    }

    fn prompt_result(&mut self, message: &Value) {
        prompt_usage(
            &mut self.pending_prompts,
            &mut self.usage,
            &mut self.quota,
            message,
        );
    }

    pub fn record(&mut self, mut event: Value) {
        event["time_unix_ms"] = json!(now());
        let result = self.write(&event);
        if let Err(error) = result {
            self.error = Some(error.to_string());
        }
    }

    fn write(&mut self, event: &Value) -> MainResult<()> {
        if let Some(file) = &mut self.file {
            serde_json::to_writer(&mut *file, event)?;
            file.write_all(b"\n")?;
            file.flush()?;
        }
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

fn prompt_usage(
    pending: &mut HashSet<String>,
    usage: &mut Usage,
    quota: &mut Value,
    message: &Value,
) {
    let Some(key) = id_key(&message["id"]) else {
        return;
    };
    if !pending.remove(&key) {
        return;
    }
    let reported = &message["result"]["usage"];
    add_usage(&mut usage.total, reported, "totalTokens");
    add_usage(&mut usage.input, reported, "inputTokens");
    add_usage(&mut usage.cached_read, reported, "cachedReadTokens");
    add_usage(&mut usage.output, reported, "outputTokens");
    add_usage(&mut usage.thought, reported, "thoughtTokens");
    *quota = message["result"]["_meta"]["quota"].clone();
}

fn id_key(value: &Value) -> Option<String> {
    if let Some(number) = value.as_u64() {
        return Some(number.to_string());
    }
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    None
}

fn add_usage(target: &mut u64, usage: &Value, key: &str) {
    if let Some(value) = usage[key].as_u64() {
        *target += value;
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

#[cfg(test)]
mod tests {
    use super::{Usage, prompt_usage};
    use serde_json::{Value, json};
    use std::collections::HashSet;

    #[test]
    fn only_matching_prompt_responses_count_once_and_last_quota_wins() {
        let mut pending = HashSet::new();
        let mut usage = Usage::default();
        let mut quota = Value::Null;
        for turn in 1..=4 {
            let response = json!({"id":turn,"result":{
                "usage":{"totalTokens":10,"inputTokens":4,"cachedReadTokens":1,
                    "outputTokens":5,"thoughtTokens":2}, "_meta":{"quota":{"left":8-turn}}
            }});
            prompt_usage(&mut pending, &mut usage, &mut quota, &response);
            pending.insert(turn.to_string());
            prompt_usage(&mut pending, &mut usage, &mut quota, &response);
            prompt_usage(&mut pending, &mut usage, &mut quota, &response);
            assert_eq!(usage.total, turn * 10);
            assert_eq!(usage.input, turn * 4);
            assert_eq!(usage.cached_read, turn);
            assert_eq!(usage.output, turn * 5);
            assert_eq!(usage.thought, turn * 2);
            assert_eq!(quota["left"], 8 - turn);
        }
        assert!(pending.is_empty());
    }

    #[test]
    fn absent_or_invalid_usage_is_zero_and_string_ids_work() {
        let mut pending = HashSet::from(["prompt".into()]);
        let mut usage = Usage::default();
        let mut quota = json!({"old":true});
        prompt_usage(
            &mut pending,
            &mut usage,
            &mut quota,
            &json!({"id":"prompt",
            "result":{"usage":{"totalTokens":-1,"inputTokens":"bad"}}}),
        );
        assert_eq!(usage.total, 0);
        assert_eq!(usage.input, 0);
        assert_eq!(usage.cached_read, 0);
        assert_eq!(usage.output, 0);
        assert_eq!(usage.thought, 0);
        assert!(quota.is_null());
        assert!(pending.is_empty());
    }
}
