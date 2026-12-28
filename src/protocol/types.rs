use std::collections::HashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub app: Option<String>,
    pub state: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub progress: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Foreground {
    #[serde(default)]
    pub pid: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Terminal {
    pub address: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: String,
    pub state: String,
    #[serde(default)]
    pub status: Option<Status>,
    /// Agent sessions the core tracks by id, as in
    /// `{"ses_abc":{"app":"opencode","state":"idle"}}`. The id is the
    /// session the agent is running, which is what `herdr.session` pins.
    #[serde(default)]
    pub records: HashMap<String, Status>,
    #[serde(default)]
    pub labels: HashMap<String, String>,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub turn: u64,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub foreground: Option<Foreground>,
    #[serde(default)]
    pub created_ms: Option<u64>,
    #[serde(default)]
    pub finished_ms: Option<u64>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Program and arguments the terminal was created with.
    #[serde(default)]
    pub argv: Vec<String>,
    /// The core parks a kept terminal as a shell when it restarts.
    #[serde(default)]
    pub keep: bool,
    /// Template that started it, when it came from one.
    #[serde(default)]
    pub template: Option<String>,
    /// Why a finished terminal ended: `killed`, `exited`, ...
    #[serde(default)]
    pub reason: Option<String>,
    /// The terminal that started this one, when it was delegated by another
    /// (a subagent). Absent for a tab the user opened.
    #[serde(default)]
    pub parent: Option<String>,
}

impl Terminal {
    pub fn display_name(&self) -> &str {
        if let Some(tab) = self.labels.get("herdr.tab") {
            if !tab.is_empty() {
                return tab;
            }
        }
        if let Some(ref n) = self.name {
            if !n.is_empty() {
                return n;
            }
        }
        &self.address
    }

    pub fn current_working_dir(&self) -> Option<&str> {
        if let Some(ref fg) = self.foreground {
            if let Some(ref cwd) = fg.cwd {
                if !cwd.is_empty() {
                    return Some(cwd.as_str());
                }
            }
        }
        if let Some(ref cwd) = self.cwd {
            if !cwd.is_empty() {
                return Some(cwd.as_str());
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub generation: u32,
    pub framed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloResult {
    pub generation: u32,
    pub version: String,
    #[serde(default)]
    pub features: Vec<String>,
    pub framed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribeResult {
    #[serde(default)]
    pub channel: Option<u32>,
    pub seq: u64,
    pub terminals: Vec<Terminal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachParams {
    pub terminal: String,
    pub cols: u16,
    pub rows: u16,
    /// Scrollback lines to show first (main screen only). Without this, the
    /// core defaults to 0 and only replays the live screen, leaving the local
    /// emulator with 0 lines of history after a tab switch.
    pub history: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachResult {
    pub channel: u32,
    pub terminal: Terminal,
    #[serde(default)]
    pub automatic_input: bool,
    #[serde(default)]
    pub resize_notifications: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest<P> {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    pub params: P,
}

impl<P: Serialize> JsonRpcRequest<P> {
    pub fn new(id: u64, method: impl Into<String>, params: P) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse<T> {
    pub jsonrpc: String,
    pub id: Option<u64>,
    pub result: Option<T>,
    pub error: Option<JsonRpcError>,
}

/// Payload of one `events.subscribe` `status` event.
///
/// The core does not send the program's status on its own: it wraps it with its
/// own bookkeeping, as in
/// `{"records":{},"reported":true,"status":{"app":"antigravity","state":"done"}}`.
/// Deserializing that as a bare [`Status`] fails with "missing field `state`",
/// which is why this client never processed a single `status` event and only a
/// finished process or a bell could ever raise a toast.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusEvent {
    /// What the program reported, absent when it never did.
    #[serde(default)]
    pub status: Option<Status>,
    /// Other records the same program reports on, by id.
    #[serde(default)]
    pub records: HashMap<String, Status>,
    #[serde(default)]
    pub reported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventParams {
    #[serde(default)]
    pub terminal: Option<String>,
    #[serde(rename = "type", default)]
    pub type_: Option<String>,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Option<EventParams>,
}
