//! When attaching to a pane means the pane has to be resized.
//!
//! Sending `Frame::resize` on every attach made `pi` and `opencode` reflow their
//! whole screen on each tab switch — the visible clear plus full redraw. The
//! resize is only news when the size this client wants differs from the one it
//! already imposed, or when the core changed the size behind its back.
//!
//! The decision lives here, as one pure function, because the two attach paths
//! (`AttachResult` and the stream auto-adopt that beats it) used to answer it
//! differently: the second one only existed to send an unconditional resize, and
//! that frame was the redundant one.
//!
//! The other half of an attach is knowing which answer on channel 0 belongs to it:
//! see [`PendingAttaches`].

use std::collections::HashMap;

use crate::protocol::types::{AttachResult, JsonRpcError, JsonRpcResponse};

/// The size this client last imposed on a pane, and the size the core reported
/// at that same moment.
pub type Imposed = ((u16, u16), (u16, u16));

/// A size the core reported, or `None` when it reported nothing usable.
///
/// A pane the core has not laid out yet reports zero columns or rows; comparing
/// against that would always look like a change.
pub fn core_size(cols: u16, rows: u16) -> Option<(u16, u16)> {
    if cols > 0 && rows > 0 {
        Some((cols, rows))
    } else {
        None
    }
}

/// Whether attaching to a pane has to send `Frame::resize`.
///
/// The attach is the only place that sends it. When nothing is known about the
/// pane — the first visit to that tab, or a core that reported no size — the
/// resize is sent: a pane that was never sized by this client is exactly the one
/// that needs it.
pub fn needs_resize(imposed: Option<Imposed>, target: (u16, u16), core: Option<(u16, u16)>) -> bool {
    match (imposed, core) {
        (Some((imposed_size, seen_size)), Some(core_size)) => {
            imposed_size != target || seen_size != core_size
        }
        _ => true,
    }
}

/// What the core said about one `terminal.attach`.
pub enum AttachAnswer {
    /// The stream to draw, bound to its channel.
    Attached(Box<AttachResult>),
    /// The pane cannot be attached: show why instead of an empty viewport.
    Failed(JsonRpcError),
}

/// The `terminal.attach` requests this client sent and has not answered yet.
///
/// Channel 0 carries every RPC answer there is, so a frame on it is not news by
/// itself: it is the answer to *one* request. Without the request id, a failed
/// `doc.set` — an error with `result: None`, exactly like a failed attach — was
/// read as an attach error and painted "this terminal cannot be attached" over
/// the tab in front while its stream kept running.
#[derive(Debug, Default)]
pub struct PendingAttaches {
    by_id: HashMap<u64, String>,
}

impl PendingAttaches {
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember that request `id` asks to attach `address`.
    pub fn insert(&mut self, id: u64, address: &str) {
        self.by_id.insert(id, address.to_string());
    }

    /// The answer `payload` gives, when it is the answer to an attach this client
    /// is still waiting for: the terminal it went to, and what the core said.
    ///
    /// The request is claimed before the payload is read, so an unreadable answer
    /// to a tracked attach cannot sit in the map forever.
    pub fn take_answer(&mut self, payload: &[u8]) -> Option<(String, AttachAnswer)> {
        let res = serde_json::from_slice::<JsonRpcResponse<serde_json::Value>>(payload).ok()?;
        let address = self.by_id.remove(&res.id?)?;
        match (res.result, res.error) {
            (_, Some(err)) => Some((address, AttachAnswer::Failed(err))),
            (Some(value), None) => serde_json::from_value::<AttachResult>(value)
                .ok()
                .map(|att| (address, AttachAnswer::Attached(Box::new(att)))),
            (None, None) => None,
        }
    }

    /// Drop the requests for `address`: its terminal is gone, so nothing can
    /// answer them any more.
    pub fn forget_terminal(&mut self, address: &str) {
        self.by_id.retain(|_, pending| pending != address);
    }

    /// How many attaches this client is still waiting for.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}
