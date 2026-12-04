//! Scrollback contract.
//!
//! An inline TUI keeps repainting regions of a screen it believes is current.
//! If the viewer stays parked in history while that happens, the frozen view and
//! the fresh repaints end up mixed on screen, which is what made panes look
//! garbled after scrolling. So the offset snaps back to the live view as soon as
//! the program writes, and history stays readable while the program is quiet.

use std::sync::mpsc::channel;

use hc_tabs::vt::VtEmulator;

fn emulator_with_history() -> VtEmulator {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", 40, 10, tx);
    for i in 0..40 {
        vt.advance(format!("line {i}\r\n").as_bytes());
    }
    vt
}

#[test]
fn history_stays_readable_while_the_program_is_quiet() {
    let mut vt = emulator_with_history();
    assert_eq!(vt.display_offset(), 0);

    vt.scroll_up(5);
    assert_eq!(
        vt.display_offset(),
        5,
        "scrolling must move the viewer into history"
    );

    // Nothing arrives: the view stays where the user put it.
    assert_eq!(vt.display_offset(), 5);
}

#[test]
fn writing_while_scrolled_snaps_back_to_the_live_view() {
    let mut vt = emulator_with_history();
    vt.scroll_up(7);
    assert_eq!(vt.display_offset(), 7);

    vt.advance(b"fresh output\n");

    assert_eq!(
        vt.display_offset(),
        0,
        "output must return the viewer to the live view instead of mixing with it"
    );
}

#[test]
fn a_scrolled_view_does_not_drift_after_repeated_output() {
    let mut vt = emulator_with_history();
    vt.scroll_up(4);

    for _ in 0..5 {
        vt.advance(b"tick\n");
        assert_eq!(vt.display_offset(), 0);
    }
}

#[test]
fn attach_params_requests_scrollback_history_from_core() {
    let params = hc_tabs::protocol::types::AttachParams {
        terminal: "t32".to_string(),
        cols: 120,
        rows: 34,
        history: 5000,
    };
    let json = serde_json::to_value(&params).expect("serialize AttachParams");
    assert_eq!(json["terminal"], "t32");
    assert_eq!(json["cols"], 120);
    assert_eq!(json["rows"], 34);
    assert_eq!(
        json["history"], 5000,
        "terminal.attach must request history so scrollback survives tab switches"
    );
}

