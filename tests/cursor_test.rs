//! One cursor shape for every pane.
//!
//! Reported: the cursor was a fat block in one surface and an underscore in
//! another, because the shape came from whatever the host had and from whatever
//! each program asked for. A pane's escapes never reach the console — the client
//! is the only writer — so the shape is a choice this client makes once.

use hc_tabs::cursor::{shape_from, DEFAULT_SHAPE, RESET_SHAPE};

/// Nothing set is still one shape, and it is the thin bar.
#[test]
fn the_default_is_a_thin_bar() {
    assert_eq!(shape_from(None), Some(DEFAULT_SHAPE));
    assert_eq!(shape_from(None), Some("\x1b[5 q"), "a blinking bar, `CSI 5 SP q`");
    assert_eq!(shape_from(Some("")), Some(DEFAULT_SHAPE), "an empty value is unset");
    assert_eq!(shape_from(Some("   ")), Some(DEFAULT_SHAPE));
}

/// The names it answers to, in any case and with the padding a shell leaves.
#[test]
fn every_name_picks_its_shape() {
    assert_eq!(shape_from(Some("bar")), Some("\x1b[5 q"));
    assert_eq!(shape_from(Some("Beam")), Some("\x1b[5 q"), "Alacritty's word for it");
    assert_eq!(shape_from(Some(" Bar ")), Some("\x1b[5 q"));
    assert_eq!(shape_from(Some("steady-bar")), Some("\x1b[6 q"));
    assert_eq!(shape_from(Some("block")), Some("\x1b[1 q"));
    assert_eq!(shape_from(Some("steady-block")), Some("\x1b[2 q"));
    assert_eq!(shape_from(Some("underline")), Some("\x1b[3 q"));
    assert_eq!(shape_from(Some("steady-underline")), Some("\x1b[4 q"));
}

/// `default` is the way back to the host's own cursor, and it is the only one.
#[test]
fn the_host_shape_is_asked_for_by_name() {
    assert_eq!(shape_from(Some("default")), None);
    assert_eq!(shape_from(Some("off")), None);
    assert_eq!(shape_from(Some("host")), None);
}

/// A typo keeps the bar: falling through to the console's own shape is the
/// defect the variable exists to fix, so an unknown word must not undo it.
#[test]
fn an_unknown_name_never_hands_the_shape_back() {
    assert_eq!(shape_from(Some("thin")), Some(DEFAULT_SHAPE));
    assert_eq!(shape_from(Some("\x1b[1 q")), Some(DEFAULT_SHAPE), "an escape is not a name");
}

/// Leaving restores what the host had, or a closed pane would keep the bar on a
/// console the client no longer owns.
#[test]
fn leaving_asks_for_the_user_shape_back() {
    assert_eq!(RESET_SHAPE, "\x1b[0 q");
}

use std::sync::mpsc::channel;

use hc_tabs::render::{Renderer, TabBarPosition};
use hc_tabs::vt::VtEmulator;

/// One frame of a single pane, exactly as the client writes it.
fn frame_for(input: &str) -> String {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", 40, 4, tx);
    vt.advance(input.as_bytes());

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &[], None, 40, 5, false, None)
        .expect("render");
    String::from_utf8_lossy(&out).into_owned()
}

/// `DECTCEM` belongs to the program: a TUI that paints its own caret hides the
/// terminal's (`CSI ? 25 l`), and a client that shows one anyway puts two carets on
/// the same cell — a block with a bar inside it.
#[test]
fn a_program_that_hid_the_cursor_keeps_it_hidden() {
    let frame = frame_for("\x1b[?25lhello");
    assert!(
        !frame.contains("\x1b[?25h"),
        "the client showed a cursor the program hid: {frame:?}"
    );
}

/// The other half: a program that leaves the cursor to the terminal still gets it,
/// positioned where the pane put it.
#[test]
fn a_visible_cursor_is_still_shown() {
    let frame = frame_for("hello");
    assert!(
        frame.contains("\x1b[2;6H\x1b[?25h"),
        "the bar sits after the fifth column of the first pane row: {frame:?}"
    );
}
