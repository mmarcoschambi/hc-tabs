//! Live panes: one `VtEmulator` (and one stream channel) per visited tab.
//!
//! A tab switch used to tear the single emulator down and ask the core to attach
//! again, so the first paint was an empty grid followed by whatever the replay had
//! sent so far: the black frame, the half-drawn layout, and the jump back to the
//! bottom of the history the user saw. Keeping the emulator and its channel alive
//! per tab removes all three, and this pool is what makes "alive" bounded: at most
//! `MAX_LIVE_PANES` terminals stay resident, the least recently used one is
//! evicted (its `Term` dropped and its channel closed) when a new tab needs a
//! slot, and the history each `Term` keeps is capped by `vt::scrollback_lines()`.
//!
//! The block on the client's own monitor is not fully free, so the tunables here
//! are the whole RAM story: `MAX_LIVE_PANES * vt::scrollback_lines()`.
//!
//! This module is pure state and lifecycle: it never parses a frame, never writes
//! to the terminal and never touches the RPC pipe. Everything that has to leave
//! the process (closing a channel, attaching a terminal) is a decision returned to
//! the caller.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::vt::{VtEmulator, VtEvent};

/// How many visited tabs keep a live emulator and stream at once.
///
/// Each one costs up to `vt::scrollback_lines()` of scrollback plus one core
/// channel, so this is the number that bounds the pool: at the default 500 lines
/// a filled pane is 1.42 MB, which puts the pool's ceiling at 5.7 MB instead of the
/// 43.8 MB eight panes cost at 2000 lines. `HC_TABS_HISTORY` moves that number —
/// raising it moves the ceiling with it, up to `4 * vt::MAX_HISTORY_LINES`.
///
/// Four is the point where the cap stops being free: a tab evicted from the pool
/// has to re-attach when the user comes back, and that costs one replay. Keeping
/// eight resident bought three extra tabs that would survive without a replay and
/// charged five tabs' worth of history for them.
pub const MAX_LIVE_PANES: usize = 4;

/// How many "already closed" channel ids stay remembered.
///
/// The core reuses channel ids, so the set is authority (a trailing frame from a
/// closed channel must not be adopted again) and has to be bounded: without a cap
/// it grows for the life of the process, and an old id would shadow a channel that
/// was later reused.
pub const MAX_CLOSED_CHANNELS: usize = 128;

/// How many replay bytes a channel may buffer before its `AttachResult` arrives.
///
/// The window is one RPC round trip, so a normal replay never reaches this; it is
/// a runaway guard, never a limit the client plans around. One MiB sits four times
/// above the largest replay the pool asks for (500 lines of scrollback for one
/// pane), so an attach that never answers costs a quarter of what four MiB did
/// while a real replay still fits with room to spare.
pub const MAX_EARLY_BYTES: usize = 1024 * 1024;

/// How many channels may wait for their `AttachResult` at once.
///
/// An attach that never answers (it failed, or its tab went away) would otherwise
/// leave its buffer behind for the life of the process. Only a couple of attaches
/// are ever in flight, so this is a leak guard, not a working limit.
pub const MAX_EARLY_CHANNELS: usize = 8;

/// What switching to a tab has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchPlan {
    /// The tab already owns a live emulator and an open stream: touch it and
    /// repaint. Nothing is closed, reset or attached.
    Live { channel: u32 },
    /// The tab was never visited, or it was evicted: create the emulator and
    /// attach, and let the first paint wait for that pane's replay.
    Attach,
}

/// The pane that had to go to make room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eviction {
    pub address: String,
    /// The stream the caller has to close, when the evicted pane still had one.
    pub channel: Option<u32>,
}

/// How much of a channel's early replay was drained by the bind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BindDrain {
    pub frames: usize,
    pub bytes: usize,
}

/// One live tab.
pub struct PaneState {
    pub address: String,
    pub vt: VtEmulator,
    pub channel: Option<u32>,
    pub automatic_input: bool,
    /// Monotonic access counter; the pool evicts the smallest non-active value.
    pub last_used: u64,
    pub has_rendered_first_paint: bool,
    pub last_attach_time: Option<Instant>,
    pub last_pty_time: Option<Instant>,
    pub sync_output_active: bool,
    pub sync_output_start: Option<Instant>,
    pub unattachable: bool,
}

impl PaneState {
    fn new(
        address: impl Into<String>,
        cols: u16,
        rows: u16,
        last_used: u64,
        tx: &Sender<VtEvent>,
    ) -> Self {
        let address = address.into();
        Self {
            vt: VtEmulator::new(&address, cols, rows, tx.clone()),
            address,
            channel: None,
            automatic_input: false,
            last_used,
            has_rendered_first_paint: false,
            last_attach_time: None,
            last_pty_time: None,
            sync_output_active: false,
            sync_output_start: None,
            unattachable: false,
        }
    }

    /// Start the first paint of an attach: the replay of this pane is about to
    /// arrive and the previous tab's frame stays on screen until it settles.
    ///
    /// The grid starts clean because a replay is a complete screen: applying it
    /// over the screen a pane still held when its stream closed would leave the
    /// old content behind every row the replay does not rewrite, and double its
    /// scrollback. A brand-new `Term` pays one allocation it did not need; an
    /// attach is rare enough that correctness is the better trade.
    pub fn begin_attach(&mut self) {
        self.vt.reset_state();
        self.channel = None;
        self.automatic_input = false;
        self.unattachable = false;
        self.has_rendered_first_paint = false;
        self.last_attach_time = Some(Instant::now());
        self.last_pty_time = None;
        self.sync_output_active = false;
        self.sync_output_start = None;
    }

    pub fn is_live(&self) -> bool {
        self.channel.is_some()
    }

    /// Apply output that arrived for this pane, whether or not it is on screen.
    ///
    /// Parsing is the cheap half of a byte: the render is what costs frames, and a
    /// background pane never asks for one.
    pub fn apply_output(&mut self, payload: &[u8]) {
        // A retired grid holds the notice for a program that exited. Bytes the core
        // had already queued for its stream would draw over that notice, and nothing
        // would repaint it: the program that produced them is gone, so the notice is
        // the correct screen. Dropping them loses nothing, because the moment the
        // core closes the stream the pane re-attaches on the next switch and the
        // replay replaces the whole screen anyway.
        if self.unattachable {
            return;
        }
        self.vt.advance(payload);
    }

    /// Retire a pane whose program has exited.
    ///
    /// The pane stays — it owns the grid the notice is drawn in, and the tab is
    /// still on the strip — but its history goes. A `Term` keeps 2.83 KB per
    /// scrollback line at 118 columns, and that history is unreachable the moment
    /// the program that could scroll it is gone: leaving it in place cost the pool
    /// slot the same megabytes a live tab costs, for output no key can bring back.
    ///
    /// `unattachable` is the flag the notice depends on: it makes `apply_output`
    /// drop the bytes still queued for the dead program's stream. It does not stop
    /// a switch from attaching — the core restarts a kept terminal at the same
    /// address after a loss, and the attach is the only thing that proves liveness.
    pub fn retire(&mut self) {
        self.vt.reset_state();
        // The channel is left alone on purpose: while it is still open the pane reads
        // as live, so nothing re-attaches and the notice stays on screen. When the
        // stream does close, the normal release path clears the channel and the pool's
        // index together, and the next switch attaches as usual.
        self.sync_output_active = false;
        self.sync_output_start = None;
        self.automatic_input = false;
        self.unattachable = true;
        self.has_rendered_first_paint = false;
        self.last_attach_time = None;
        self.last_pty_time = None;
    }

    /// Forget the synchronization state of a stream that is gone.
    fn release(&mut self) {
        self.channel = None;
        self.sync_output_active = false;
        self.sync_output_start = None;
    }
}

/// The live panes, keyed by terminal address, plus the channel index that makes
/// stream frames routable without guessing.
pub struct PanePool {
    panes: HashMap<String, PaneState>,
    channel_to_addr: HashMap<u32, String>,
    /// Replay that arrived for a channel whose `AttachResult` is still in flight.
    early_frames: HashMap<u32, Vec<Vec<u8>>>,
    early_bytes: HashMap<u32, usize>,
    /// Arrival order of the buffered channels, so the oldest one is the one a full
    /// buffer drops.
    early_order: VecDeque<u32>,
    closed: HashSet<u32>,
    closed_order: VecDeque<u32>,
    clock: u64,
    /// The empty viewport drawn when there is no tab at all. It is not a pane: it
    /// has no address, no channel and never counts toward the cap.
    scratch: Option<PaneState>,
}

impl Default for PanePool {
    fn default() -> Self {
        Self::new()
    }
}

impl PanePool {
    pub fn new() -> Self {
        Self {
            panes: HashMap::new(),
            channel_to_addr: HashMap::new(),
            early_frames: HashMap::new(),
            early_bytes: HashMap::new(),
            early_order: VecDeque::new(),
            closed: HashSet::new(),
            closed_order: VecDeque::new(),
            clock: 0,
            scratch: None,
        }
    }

    pub fn len(&self) -> usize {
        self.panes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.panes.is_empty()
    }

    pub fn contains(&self, address: &str) -> bool {
        self.panes.contains_key(address)
    }

    pub fn get(&self, address: &str) -> Option<&PaneState> {
        self.panes.get(address)
    }

    pub fn get_mut(&mut self, address: &str) -> Option<&mut PaneState> {
        self.panes.get_mut(address)
    }

    /// The pane of the tab in front, which is the only one allowed to paint,
    /// resize or take input.
    pub fn active(&self, address: Option<&str>) -> Option<&PaneState> {
        address.and_then(|address| self.panes.get(address))
    }

    pub fn active_mut(&mut self, address: Option<&str>) -> Option<&mut PaneState> {
        address.and_then(|address| self.panes.get_mut(address))
    }

    /// The stream channel of a pane, when it has one open.
    pub fn channel_of(&self, address: &str) -> Option<u32> {
        self.panes.get(address).and_then(|pane| pane.channel)
    }

    /// The pane that owns a stream channel.
    pub fn addr_for_channel(&self, channel: u32) -> Option<&str> {
        self.channel_to_addr.get(&channel).map(String::as_str)
    }

    /// Bump the access clock and mark a pane as just used.
    fn touch(&mut self, address: &str) -> u64 {
        self.clock += 1;
        if let Some(pane) = self.panes.get_mut(address) {
            pane.last_used = self.clock;
        }
        self.clock
    }

    /// The pane of `address`, created on first visit.
    ///
    /// Lazy on purpose: a space can list far more tabs than the pool holds, and
    /// attaching the ones the user never opens would cost a channel and a `Term`
    /// each.
    pub fn insert(&mut self, address: &str, cols: u16, rows: u16, tx: &Sender<VtEvent>) -> &mut PaneState {
        let clock = self.touch(address);
        self.panes
            .entry(address.to_string())
            .or_insert_with(|| PaneState::new(address, cols, rows, clock, tx))
    }

    /// What switching to `address` has to do, touching it for the LRU in the
    /// process.
    pub fn switch_plan(&mut self, address: &str) -> SwitchPlan {
        self.touch(address);
        match self.panes.get(address).and_then(|pane| pane.channel) {
            Some(channel) => SwitchPlan::Live { channel },
            None => SwitchPlan::Attach,
        }
    }

    /// The pane to drop before a new tab can be inserted, if the pool is full.
    ///
    /// The active tab is never the victim: evicting what the user is looking at
    /// would close the stream that is painting. Everything else is least recently
    /// used, which is the tab the user is least likely to come back to next.
    pub fn evict_lru(&mut self, active: &str) -> Option<Eviction> {
        if self.panes.len() < MAX_LIVE_PANES {
            return None;
        }

        let victim = self
            .panes
            .values()
            .filter(|pane| pane.address != active)
            .min_by_key(|pane| pane.last_used)
            .map(|pane| pane.address.clone())?;

        let pane = self.panes.remove(&victim)?;
        if let Some(channel) = pane.channel {
            self.channel_to_addr.remove(&channel);
            self.forget_early(channel);
        }
        Some(Eviction {
            address: victim,
            channel: pane.channel,
        })
    }

    /// Drop a tab's pane, closing its stream.
    pub fn remove(&mut self, address: &str) -> Option<PaneState> {
        let pane = self.panes.remove(address)?;
        if let Some(channel) = pane.channel {
            self.channel_to_addr.remove(&channel);
            self.forget_early(channel);
        }
        Some(pane)
    }

    /// Keep a payload that arrived before the channel knew which pane it belongs
    /// to, so the replay is not lost to the race between the stream and the RPC
    /// answer.
    pub fn buffer_early(&mut self, channel: u32, payload: &[u8]) {
        if !self.early_frames.contains_key(&channel) {
            while self.early_frames.len() >= MAX_EARLY_CHANNELS {
                let Some(oldest) = self.early_order.pop_front() else {
                    break;
                };
                if self.early_frames.remove(&oldest).is_some() {
                    self.early_bytes.remove(&oldest);
                }
            }
            self.early_order.push_back(channel);
        }
        let used = self.early_bytes.entry(channel).or_insert(0);
        if used.saturating_add(payload.len()) > MAX_EARLY_BYTES {
            // A runaway replay: stop growing, keep what is there. The bound is
            // what keeps a stuck attach from eating RAM.
            return;
        }
        *used += payload.len();
        self.early_frames
            .entry(channel)
            .or_default()
            .push(payload.to_vec());
    }

    /// How many bytes are buffered for a channel that has no `AttachResult` yet.
    pub fn early_len(&self, channel: u32) -> usize {
        self.early_frames.get(&channel).map(Vec::len).unwrap_or(0)
    }

    /// How many channels are waiting for their `AttachResult`.
    pub fn early_channels(&self) -> usize {
        self.early_frames.len()
    }

    /// Take a channel's buffered replay out of all three indexes at once.
    ///
    /// Every path that consumes or drops a buffer has to release its slot in the
    /// arrival queue too: the queue is capped, and a slot nobody releases is a
    /// slot the next channel cannot use, for the whole life of the process.
    fn take_early(&mut self, channel: u32) -> Vec<Vec<u8>> {
        self.early_bytes.remove(&channel);
        self.early_order.retain(|id| *id != channel);
        self.early_frames.remove(&channel).unwrap_or_default()
    }

    /// Drop a channel's buffer without using it.
    fn forget_early(&mut self, channel: u32) {
        let _ = self.take_early(channel);
    }

    /// Bind `channel` to its pane and play the replay that arrived early.
    ///
    /// The pane is sized before the first byte is parsed: a `Term` still carrying
    /// another tab's geometry lays the replay out at the wrong width and the
    /// correction that follows is the double layout the user sees as a duck.
    pub fn bind_channel(
        &mut self,
        address: &str,
        channel: u32,
        cols: u16,
        rows: u16,
    ) -> BindDrain {
        self.forget_closed(channel);
        let chunks = self.take_early(channel);

        // A bind for a pane that is gone (its tab closed while the attach was still in
        // flight) has no destination. Leave the channel alone: whatever owns it now
        // keeps it, and touching the index here is what made a pane go deaf.
        if !self.panes.contains_key(address) {
            return BindDrain::default();
        }

        // The core reuses channel ids. Whoever held this one before is not its owner
        // any more, and leaving its `channel` set would make its own removal later
        // delete the mapping of the pane that owns the id now: that pane would stop
        // receiving output, silently.
        if let Some(previous_owner) = self.channel_to_addr.get(&channel).cloned() {
            if previous_owner != address {
                if let Some(pane) = self.panes.get_mut(&previous_owner) {
                    if pane.channel == Some(channel) {
                        pane.release();
                    }
                }
            }
        }

        let pane = self.panes.get_mut(address).expect("the pane was checked above");
        if let Some(previous) = pane.channel.replace(channel) {
            if previous != channel {
                self.channel_to_addr.remove(&previous);
            }
        }
        self.channel_to_addr
            .insert(channel, pane.address.clone());

        pane.vt.resize(cols, rows);

        let mut drained = BindDrain::default();
        for chunk in &chunks {
            drained.frames += 1;
            drained.bytes += chunk.len();
            pane.vt.advance(chunk);
        }
        if drained.frames > 0 {
            pane.last_pty_time = Some(Instant::now());
        }
        drained
    }

    /// The stream of a channel closed. Returns the pane it belonged to.
    pub fn release_channel(&mut self, channel: u32) -> Option<String> {
        let address = self.channel_to_addr.remove(&channel)?;
        if let Some(pane) = self.panes.get_mut(&address) {
            if pane.channel == Some(channel) {
                pane.release();
            }
        }
        Some(address)
    }

    /// Remember that a channel is closed, so a trailing frame is not adopted.
    pub fn mark_closed(&mut self, channel: u32) {
        if self.closed.insert(channel) {
            self.closed_order.push_back(channel);
        }
        while self.closed_order.len() > MAX_CLOSED_CHANNELS {
            if let Some(old) = self.closed_order.pop_front() {
                self.closed.remove(&old);
            }
        }
    }

    pub fn is_closed(&self, channel: u32) -> bool {
        self.closed.contains(&channel)
    }

    /// How many ordered slots the tombstone and early-replay queues hold.
    ///
    /// Both queues are capped, and a slot that is never released eats the cap the
    /// next channel needs. This is how the tests prove the release happens.
    pub fn bookkeeping_slots(&self) -> (usize, usize) {
        (self.early_order.len(), self.closed_order.len())
    }

    /// A reused channel id is live again: it is no longer a tombstone.
    pub fn forget_closed(&mut self, channel: u32) {
        self.closed.remove(&channel);
        // The queue owns the slots the cap counts: an id that comes back live has
        // to give its slot back, or the stale copy stays in front and later evicts
        // the fresh tombstone this very call was about to protect.
        self.closed_order.retain(|id| *id != channel);
    }

    /// The empty viewport of a space with no tabs.
    ///
    /// The renderer always draws one frame, tab bar included, so it always needs a
    /// `Term`; this one costs one screen and never takes a pool slot.
    pub fn scratch(&mut self, cols: u16, rows: u16, tx: &Sender<VtEvent>) -> &mut PaneState {
        let pane = self
            .scratch
            .get_or_insert_with(|| PaneState::new(String::new(), cols, rows, 0, tx));
        if pane.vt.size.cols != cols as usize || pane.vt.size.rows != rows as usize {
            pane.vt.resize(cols, rows);
        }
        pane
    }
}
