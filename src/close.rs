//! Closing a tab without leaving a zombie behind.
//!
//! `terminal.rm` only accepts a finished terminal: it answers `-32000 live`
//! while the process is still there, and `terminal.kill` ends the program
//! asynchronously (hangup, then terminate, then kill). Sending both back to back
//! — which this client used to do — made the removal fail in silence, left the
//! terminal behind as `finished`/`killed`, and `restore::plan` started it again
//! on the next launch.
//!
//! Two things are pure here so they can be tested without a core: what to send
//! for one terminal, and which of the terminals being closed became removable.

use std::collections::{HashMap, HashSet};

use crate::protocol::frame::{Frame, KIND_DATA};
use crate::protocol::types::{EventNotification, JsonRpcResponse, Terminal};

/// The label that puts a terminal in a space.
pub const SPACE_LABEL: &str = "herdr.space";

/// One RPC to send while closing a tab, in this order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseStep {
    /// Take the terminal out of its space first. Even if the kill never lands —
    /// the client is closed one millisecond later — a restart cannot bring the
    /// tab back, because it is no longer part of the space.
    DetachSpace { terminal: String },
    /// The program is already gone: the terminal can be dropped.
    Remove { terminal: String },
    /// The program is alive: end it, and drop the terminal once the core reports
    /// it finished.
    Kill { terminal: String },
}

/// Steps to close one tab.
pub fn close_steps(term: &Terminal) -> Vec<CloseStep> {
    let mut steps = Vec::new();
    let in_space = term
        .labels
        .get(SPACE_LABEL)
        .map(|space| !space.is_empty())
        .unwrap_or(false);
    if in_space {
        steps.push(CloseStep::DetachSpace {
            terminal: term.address.clone(),
        });
    }
    if term.state == "finished" {
        steps.push(CloseStep::Remove {
            terminal: term.address.clone(),
        });
    } else {
        steps.push(CloseStep::Kill {
            terminal: term.address.clone(),
        });
    }
    steps
}

/// Tabs whose program is being ended and whose `terminal.rm` still waits for it.
#[derive(Default)]
pub struct PendingRemovals {
    /// `terminal.kill` request id → the terminal it ends.
    kills: HashMap<u64, String>,
    /// Terminals being closed, whether or not their kill already answered.
    awaiting: HashSet<String>,
}

impl PendingRemovals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember a kill in flight for `address`.
    pub fn begin(&mut self, kill_request: u64, address: &str) {
        self.kills.insert(kill_request, address.to_string());
        self.awaiting.insert(address.to_string());
    }

    /// Is this terminal one this client is closing?
    pub fn is_awaiting(&self, address: &str) -> bool {
        self.awaiting.contains(address)
    }

    /// The core reported it removed: stop waiting for it.
    pub fn forget(&mut self, address: &str) {
        self.awaiting.remove(address);
        self.kills.retain(|_, pending| pending != address);
    }

    /// Every terminal still waiting for its removal.
    pub fn addresses(&self) -> Vec<String> {
        self.awaiting.iter().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.awaiting.is_empty()
    }
}

/// Read one pipe frame and report which pending terminals may now be removed.
///
/// Two things free a removal:
///
/// - the `terminal.kill` answer, when it says the program is gone;
/// - the `finished` event, for a kill that answered while the program was still
///   live (the core finishes it a moment later, and only then accepts the `rm`).
pub fn settle_frame(
    frame: &Frame,
    events_channel: Option<u32>,
    pending: &mut PendingRemovals,
) -> Vec<String> {
    if frame.channel == 0 && frame.kind == KIND_DATA {
        let Ok(response) = serde_json::from_slice::<JsonRpcResponse<Terminal>>(&frame.payload) else {
            return Vec::new();
        };
        let Some(request) = response.id else {
            return Vec::new();
        };
        let Some(address) = pending.kills.remove(&request) else {
            return Vec::new();
        };
        // No result at all means the core could not find it any more, which is
        // the same outcome for us: the terminal is not live.
        let gone = response
            .result
            .as_ref()
            .map(|term| term.state == "finished")
            .unwrap_or(true);
        return if gone { vec![address] } else { Vec::new() };
    }

    if Some(frame.channel) == events_channel && frame.kind == KIND_DATA {
        let text = String::from_utf8_lossy(&frame.payload);
        let mut removable = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(notification) = serde_json::from_str::<EventNotification>(line) else {
                continue;
            };
            if notification.method != "event" {
                continue;
            }
            let Some(params) = notification.params else {
                continue;
            };
            if params.type_.as_deref() != Some("finished") {
                continue;
            }
            if let Some(address) = params.terminal {
                if pending.is_awaiting(&address) {
                    removable.push(address);
                }
            }
        }
        return removable;
    }

    Vec::new()
}
