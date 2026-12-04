//! The pool keeps three indexes: which pane owns a channel, which channel ids are
//! tombstones, and which replays are still waiting for their `AttachResult`.
//!
//! All three drifted. `bind_channel` overwrote the channel mapping without clearing
//! the previous owner, so dropping that owner later deleted the mapping of the pane
//! that owned the id now — that pane went deaf. `forget_closed` skipped its queue, so
//! a re-closed id sat there twice and the stale copy evicted the fresh tombstone early.
//! And the early-replay queue was never released when a bind, a removal or an eviction
//! consumed its frames, so it grew for the life of the process.

use std::sync::mpsc::{channel, Receiver};

use hc_tabs::panes::{PanePool, MAX_CLOSED_CHANNELS};
use hc_tabs::vt::VtEvent;

const COLS: u16 = 40;
const ROWS: u16 = 6;

fn two_panes() -> (PanePool, Receiver<VtEvent>) {
    let (tx, rx) = channel();
    let mut pool = PanePool::new();
    pool.insert("A", COLS, ROWS, &tx);
    pool.insert("B", COLS, ROWS, &tx);
    (pool, rx)
}

#[test]
fn dropping_the_old_owner_of_a_reused_channel_does_not_deafen_the_new_one() {
    let (mut pool, _rx) = two_panes();
    pool.bind_channel("A", 7, COLS, ROWS);
    // The core reuses channel ids: the same channel now belongs to B.
    pool.bind_channel("B", 7, COLS, ROWS);
    assert_eq!(pool.addr_for_channel(7), Some("B"));
    assert_eq!(
        pool.channel_of("A"),
        None,
        "the previous owner lost the stream when the id was reused"
    );

    // Dropping A must not take B's mapping with it.
    pool.remove("A");
    assert_eq!(
        pool.addr_for_channel(7),
        Some("B"),
        "the channel still belongs to the pane that owns it"
    );
    assert_eq!(pool.channel_of("B"), Some(7), "B keeps its stream");
}

#[test]
fn a_re_closed_channel_keeps_its_tombstone() {
    let (mut pool, _rx) = two_panes();
    pool.mark_closed(7);
    pool.forget_closed(7); // the id is live again
    pool.mark_closed(7); // and it closed again: one tombstone, one slot

    for id in 0..(MAX_CLOSED_CHANNELS as u32 - 1) {
        pool.mark_closed(1000 + id);
    }

    assert!(
        pool.is_closed(7),
        "a re-closed channel keeps its tombstone through the cap"
    );
    assert_eq!(
        pool.bookkeeping_slots().1,
        MAX_CLOSED_CHANNELS,
        "and it takes one slot, not two"
    );
}

#[test]
fn binding_a_channel_releases_its_early_buffer_slot() {
    let (mut pool, _rx) = two_panes();
    for id in 0..4 {
        pool.buffer_early(20 + id, b"replay");
    }
    assert_eq!(pool.early_channels(), 4);

    for id in 0..4 {
        pool.bind_channel("A", 20 + id, COLS, ROWS);
    }

    assert_eq!(pool.early_channels(), 0);
    assert_eq!(
        pool.bookkeeping_slots().0,
        0,
        "the arrival queue must not keep the channels it already dropped"
    );
}

#[test]
fn removing_or_evicting_a_channel_releases_its_early_buffer_slot() {
    let (mut pool, _rx) = two_panes();
    pool.buffer_early(31, b"replay");
    pool.bind_channel("A", 31, COLS, ROWS);
    pool.buffer_early(31, b"late");
    pool.remove("A");

    assert_eq!(
        pool.bookkeeping_slots().0,
        0,
        "a removed channel takes no arrival slot with it"
    );
}

#[test]
fn a_bind_for_a_pane_that_is_gone_leaves_the_current_owner_alone() {
    let (mut pool, _rx) = two_panes();
    pool.bind_channel("A", 7, COLS, ROWS);
    // The id is reused: B owns it now.
    pool.bind_channel("B", 7, COLS, ROWS);

    // An attach for a tab that closed while the request was still in flight.
    let drained = pool.bind_channel("gone", 7, COLS, ROWS);

    assert_eq!(drained.frames, 0, "there is no destination for the replay");
    assert_eq!(pool.channel_of("B"), Some(7), "B did not lose its stream");
    assert_eq!(
        pool.addr_for_channel(7),
        Some("B"),
        "and the index still says so"
    );
}
