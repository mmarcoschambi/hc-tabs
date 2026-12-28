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

/// A finished terminal keeps no scrollback.
///
/// The grid of a dead tab used to stay exactly as it was: same `Term`, same
/// history, same pool slot, until eight other tabs arrived or the tab was closed
/// by hand. A `Term` at 118 columns holds 2.83 KB per scrollback line, so a
/// finished tab sat on megabytes for output nobody can reach — the program that
/// could read it is gone. Retiring it keeps the pane (so the notice has a grid to
/// be drawn in) and drops the history.
#[test]
fn a_retired_pane_keeps_no_scrollback() {
    let (tx, _rx) = channel();
    let mut pool = PanePool::new();
    let pane = pool.insert("dead", COLS, ROWS, &tx);

    // Fill the history the way a chatty program would.
    for i in 0..80 {
        pane.vt.advance(format!("line {i}\r\n").as_bytes());
    }
    pane.vt.scroll_up(10);
    assert!(
        pane.vt.display_offset() > 0,
        "the pane has to hold history before retiring it means anything"
    );
    pane.vt.scroll_to_bottom();

    pane.retire();

    pane.vt.scroll_up(10);
    assert_eq!(
        pane.vt.display_offset(),
        0,
        "a retired pane must not keep the history of a program that already exited"
    );
    assert!(
        pane.unattachable,
        "a retired pane has to say it cannot be attached, so its notice is not painted over"
    );
}

/// Retiring must not be a one-way door.
///
/// The core restarts a kept terminal at the same address after a loss, so the pane
/// that showed the exit notice may be looking at a live program on the next switch.
/// `begin_attach` is what returns it to the normal path: it clears the flag that
/// made `apply_output` drop bytes, so the replay is parsed again. A retire that
/// could not be undone left the tab dead for the rest of the session.
#[test]
fn beginning_an_attach_returns_a_retired_pane_to_the_normal_path() {
    let (tx, _rx) = channel();
    let mut pool = PanePool::new();
    let pane = pool.insert("maybe-alive", COLS, ROWS, &tx);
    pane.retire();
    assert!(pane.unattachable);

    pane.begin_attach();

    assert!(
        !pane.unattachable,
        "the switch has to be able to attach the terminal again"
    );
    pane.apply_output(b"alive again\r\n");
    let content = pane.vt.term.renderable_content();
    let drawn: String = content.display_iter.map(|cell| cell.c).collect();
    assert!(
        drawn.contains("alive again"),
        "a pane that is attaching again must parse its replay: {drawn:?}"
    );
}

/// Bytes still in flight for a retired pane must not draw over its notice.
///
/// While the stream is still open the pane counts as live, so the frames the core
/// had already queued are routed here after the `finished` event was handled. The
/// grid at that point holds the reason the program exited; appending output to it
/// would corrupt the only thing telling the user what happened, and nothing would
/// repaint it.
#[test]
fn a_retired_pane_ignores_bytes_still_in_flight() {
    let (tx, _rx) = channel();
    let mut pool = PanePool::new();
    let pane = pool.insert("dead", COLS, ROWS, &tx);
    pane.vt.advance(b"old output\r\n");
    pane.retire();

    pane.apply_output(b"bytes that were already queued\r\n");

    let content = pane.vt.term.renderable_content();
    let drawn: String = content.display_iter.map(|cell| cell.c).collect();
    assert!(
        !drawn.contains("queued"),
        "a retired grid must stay as it was: {drawn:?}"
    );
}
