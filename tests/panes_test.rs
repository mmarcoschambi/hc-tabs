//! The live-pane pool: what switching a tab costs once the pane stays resident.
//!
//! Every switch used to reset the emulator and ask for a fresh attach, so the
//! pool's two promises are the whole feature: a live pane is reused exactly as it
//! was left (grid and scroll offset included), and the pool never grows past its
//! cap or forgets which channel belongs to which tab.

use std::sync::mpsc::{channel, Receiver, Sender};

use hc_tabs::panes::{
    PanePool, PaneState, SwitchPlan, MAX_CLOSED_CHANNELS, MAX_EARLY_CHANNELS, MAX_LIVE_PANES,
};
use hc_tabs::vt::VtEvent;

const COLS: u16 = 40;
const ROWS: u16 = 6;

fn event_channel() -> (Sender<VtEvent>, Receiver<VtEvent>) {
    channel()
}

/// The text the pane is showing, top row first, without the blank tail of the
/// viewport.
fn screen_text(pane: &PaneState) -> String {
    let content = pane.vt.term.renderable_content();
    let offset = content.display_offset as i32;
    let mut rows = vec![String::new(); pane.vt.size.rows];
    for cell in content.display_iter {
        let line = cell.point.line.0 + offset;
        if line >= 0 && (line as usize) < rows.len() {
            rows[line as usize].push(cell.c);
        }
    }
    let mut rows: Vec<String> = rows.iter().map(|row| row.trim_end().to_string()).collect();
    while rows.last().map(String::is_empty).unwrap_or(false) {
        rows.pop();
    }
    rows.join("\n")
}

/// A pool holding `count` panes, each bound to a channel and showing its own name.
fn pool_with_live_panes(count: usize) -> (PanePool, Receiver<VtEvent>) {
    let (tx, rx) = event_channel();
    let mut pool = PanePool::new();
    for idx in 0..count {
        let address = format!("t{idx}");
        pool.insert(&address, COLS, ROWS, &tx)
            .apply_output(format!("pane-{idx}").as_bytes());
        pool.bind_channel(&address, 10 + idx as u32, COLS, ROWS);
    }
    (pool, rx)
}

#[test]
fn a_pool_below_the_cap_evicts_nothing() {
    let (tx, _rx) = event_channel();
    let mut pool = PanePool::new();
    for idx in 0..MAX_LIVE_PANES - 1 {
        pool.insert(&format!("t{idx}"), COLS, ROWS, &tx);
    }

    assert_eq!(pool.evict_lru("t0"), None, "there is room: nothing has to go");
    assert_eq!(pool.len(), MAX_LIVE_PANES - 1);
}

#[test]
fn a_full_pool_evicts_the_least_recently_used_pane_and_returns_its_channel() {
    let (mut pool, _rx) = pool_with_live_panes(MAX_LIVE_PANES);
    // Use everything again, in order, so the oldest access is `t0`.
    for idx in 0..MAX_LIVE_PANES {
        assert!(matches!(pool.switch_plan(&format!("t{idx}")), SwitchPlan::Live { .. }));
    }
    let active = format!("t{}", MAX_LIVE_PANES - 1);

    let evicted = pool.evict_lru(&active).expect("a full pool has to free a slot");

    assert_eq!(evicted.address, "t0", "the pane nobody looked at last goes");
    assert_eq!(evicted.channel, Some(10), "the caller needs the channel to close it");
    assert_eq!(pool.len(), MAX_LIVE_PANES - 1);
    assert!(
        !pool.contains("t0"),
        "the evicted Term has to be dropped, not kept around"
    );
    assert!(
        matches!(pool.switch_plan("t0"), SwitchPlan::Attach),
        "coming back to an evicted tab attaches again"
    );
    assert_eq!(
        pool.addr_for_channel(10),
        None,
        "a closed channel no longer belongs to a pane"
    );
    assert!(pool.contains("t1"), "every other pane stays live");
}

#[test]
fn the_active_tab_is_never_evicted() {
    let (mut pool, _rx) = pool_with_live_panes(MAX_LIVE_PANES);
    // Make the active tab the one that has not been used for the longest time.
    for idx in 1..MAX_LIVE_PANES {
        pool.switch_plan(&format!("t{idx}"));
    }

    let evicted = pool.evict_lru("t0").expect("a full pool frees a slot");

    assert_ne!(evicted.address, "t0", "evicting the pane on screen would blank it");
    assert_eq!(evicted.address, "t1");
    assert!(pool.contains("t0"), "the pane being watched stays");
    assert_eq!(pool.channel_of("t0"), Some(10));
}

#[test]
fn replay_that_arrives_before_the_attach_answer_is_kept_in_order() {
    let (tx, _rx) = event_channel();
    let mut pool = PanePool::new();
    // The stream can beat the RPC answer: nothing knows this channel yet.
    pool.buffer_early(7, b"first ");
    pool.buffer_early(7, b"second");
    assert_eq!(pool.early_len(7), 2);

    pool.insert("t0", COLS, ROWS, &tx);
    let drained = pool.bind_channel("t0", 7, COLS, ROWS);

    assert_eq!(drained.frames, 2);
    assert_eq!(drained.bytes, "first second".len());
    assert_eq!(
        screen_text(pool.get("t0").unwrap()),
        "first second",
        "the replay is parsed in the order it arrived"
    );
    assert_eq!(pool.early_len(7), 0, "the buffer is drained, not replayed twice");
    assert_eq!(pool.addr_for_channel(7), Some("t0"));

    let again = pool.bind_channel("t0", 7, COLS, ROWS);
    assert_eq!(again.frames, 0, "a second bind has nothing left to drain");
    assert_eq!(screen_text(pool.get("t0").unwrap()), "first second");
}

#[test]
fn the_bind_sizes_the_pane_before_the_replay_lands() {
    let (tx, _rx) = event_channel();
    let mut pool = PanePool::new();
    // Born at another tab's geometry, exactly like a pane that comes back after
    // its stream was closed, still holding the screen it had.
    pool.insert("t0", 10, 3, &tx)
        .apply_output(b"stale screen".as_slice());
    pool.get_mut("t0").unwrap().begin_attach();
    pool.buffer_early(7, b"replayed");

    pool.bind_channel("t0", 7, COLS, ROWS);

    let pane = pool.get("t0").unwrap();
    assert_eq!((pane.vt.size.cols, pane.vt.size.rows), (COLS as usize, ROWS as usize));
    assert_eq!(screen_text(pane), "replayed");
}

#[test]
fn switching_to_a_live_pane_keeps_its_grid_and_its_scroll_offset() {
    let (tx, _rx) = event_channel();
    let mut pool = PanePool::new();
    pool.insert("t0", 20, 3, &tx);
    pool.bind_channel("t0", 5, 20, 3);
    {
        let pane = pool.get_mut("t0").unwrap();
        pane.apply_output(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        pane.has_rendered_first_paint = true;
        pane.vt.scroll_up(2);
    }
    let before = screen_text(pool.get("t0").unwrap());
    assert_eq!(pool.get("t0").unwrap().vt.display_offset(), 2);

    let plan = pool.switch_plan("t0");

    assert_eq!(plan, SwitchPlan::Live { channel: 5 }, "the pane is reused as it is");
    let pane = pool.get("t0").unwrap();
    assert_eq!(pane.vt.display_offset(), 2, "a live pane keeps where the user was reading");
    assert_eq!(
        screen_text(pane),
        before,
        "no reset: the grid is the one the tab was left with"
    );
    assert!(
        pane.has_rendered_first_paint,
        "a live pane has already painted: the switch must not wait for a replay"
    );
}

#[test]
fn a_never_visited_tab_has_to_attach() {
    let (mut pool, _rx) = pool_with_live_panes(2);

    assert_eq!(pool.switch_plan("new"), SwitchPlan::Attach);
    assert!(!pool.contains("new"), "planning a switch does not create the pane");
}

#[test]
fn touching_a_pane_makes_it_the_last_one_the_pool_would_drop() {
    let (mut pool, _rx) = pool_with_live_panes(MAX_LIVE_PANES);
    // `t0` is now the most recently used, so `t1` is the victim.
    pool.switch_plan("t0");

    let evicted = pool.evict_lru("t0").expect("a full pool frees a slot");

    assert_eq!(evicted.address, "t1");
}

#[test]
fn background_events_carry_their_own_pane_address() {
    let (tx, rx) = event_channel();
    let mut pool = PanePool::new();
    let back = pool.insert("background", COLS, ROWS, &tx);
    back.apply_output(b"\x1b]0;background-title\x07"); // OSC 0: set title
    back.apply_output(b"\x07"); // BEL
    back.apply_output(b"\x1b[6n"); // DSR: the program wants an answer
    pool.insert("active", COLS, ROWS, &tx);

    let mut addressed = Vec::new();
    while let Ok(event) = rx.try_recv() {
        addressed.push(match event {
            VtEvent::Title(address, title) => (address, format!("title:{title}")),
            VtEvent::Bell(address) => (address, "bell".to_string()),
            VtEvent::PtyWrite(address, _) => (address, "pty".to_string()),
        });
    }

    assert!(
        !addressed.is_empty(),
        "the pane asked for a title, a bell and a reply"
    );
    for (address, what) in &addressed {
        assert_eq!(
            address, "background",
            "{what} has to say which pane produced it, not which one is on screen"
        );
    }
    assert!(
        addressed.iter().any(|(_, what)| what == "pty"),
        "the DSR reply is a write that belongs to this pane's channel"
    );
}

#[test]
fn replay_waiting_for_an_attach_that_never_comes_is_bounded() {
    let mut pool = PanePool::new();
    // Channels whose attach failed would otherwise keep their replay for the life
    // of the process: only the ones still waiting are worth RAM.
    for channel in 0..MAX_EARLY_CHANNELS as u32 + 4 {
        pool.buffer_early(channel, b"replay");
    }

    assert_eq!(pool.early_channels(), MAX_EARLY_CHANNELS);
    assert_eq!(pool.early_len(0), 0, "the oldest buffer is the one dropped");
    assert_eq!(pool.early_len(MAX_EARLY_CHANNELS as u32 + 3), 1);
}

/// The byte cap per waiting channel is 1 MiB: a replay that would cross it is
/// refused whole, and the bytes already kept stay intact for the bind to drain.
///
/// The cap is a runaway guard, not a working limit — a 500-line pane replays a
/// quarter of this — so the cost of being wrong is a replay cut short, never a
/// missing frame.
#[test]
fn a_replay_that_would_cross_one_mebibyte_is_refused() {
    const MIB: usize = 1024 * 1024;
    let (tx, _rx) = event_channel();
    let mut pool = PanePool::new();

    pool.buffer_early(7, &vec![b'x'; MIB]);
    pool.buffer_early(7, b"tail");

    assert_eq!(
        pool.early_len(7),
        1,
        "the frame that would cross the cap is refused, not truncated"
    );

    pool.insert("t0", COLS, ROWS, &tx);
    let drained = pool.bind_channel("t0", 7, COLS, ROWS);
    assert_eq!(drained.bytes, MIB, "what fit under the cap is kept");
}

#[test]
fn closed_channel_ids_are_remembered_but_bounded() {
    let mut pool = PanePool::new();
    pool.mark_closed(3);
    assert!(pool.is_closed(3));

    for channel in 100..100 + MAX_CLOSED_CHANNELS as u32 {
        pool.mark_closed(channel);
    }

    assert!(
        !pool.is_closed(3),
        "a very old tombstone ages out instead of growing the set forever"
    );
    assert!(pool.is_closed(100 + MAX_CLOSED_CHANNELS as u32 - 1));

    pool.forget_closed(100);
    assert!(!pool.is_closed(100), "a reused channel id is live again");
}
