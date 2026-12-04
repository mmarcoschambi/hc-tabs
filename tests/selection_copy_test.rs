use std::sync::mpsc::channel;

use alacritty_terminal::index::{Column, Line, Point};
use hc_tabs::vt::VtEmulator;

/// 40 columns, wide enough for the sample block.
const LAST_COLUMN: usize = 39;

/// 20 rows so nothing scrolls: screen row == content line.
/// Rows 0..7 are filler, 8..11 are the four lines we copy.
fn emulator_with_block() -> VtEmulator {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", 40, 20, tx);
    for i in 0..8 {
        vt.advance(format!("H{i}\r\n").as_bytes());
    }
    vt.advance(b"L1-INVOKE\r\n");
    vt.advance(b"L2-METHOD\r\n");
    vt.advance(b"L3-HEADERS\r\n");
    vt.advance(b"L4-BODY\r\n");
    vt
}

fn point(row: i32, column: usize) -> Point {
    Point::new(Line(row), Column(column))
}

fn block() -> &'static str {
    "L1-INVOKE\nL2-METHOD\nL3-HEADERS\nL4-BODY"
}

#[test]
fn drag_down_copies_the_block_in_reading_order() {
    let mut vt = emulator_with_block();
    vt.start_selection(point(8, 0));
    vt.update_selection(point(11, LAST_COLUMN));
    assert_eq!(vt.finish_selection().as_deref(), Some(block()));
}

/// Regression: an upwards drag used to lose the first character or two of the
/// topmost line, because the anchors kept their `Side` after alacritty swapped them.
#[test]
fn drag_up_copies_the_same_text_as_drag_down() {
    let mut vt = emulator_with_block();
    vt.start_selection(point(11, LAST_COLUMN));
    vt.update_selection(point(8, 0));
    assert_eq!(vt.finish_selection().as_deref(), Some(block()));
}

#[test]
fn detects_mouse_reporting_and_alternate_screen() {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", 80, 24, tx);
    assert!(!vt.wants_mouse(), "a plain pane must not claim mouse mode");
    assert!(!vt.in_alt_screen());

    vt.advance(b"\x1b[?1049h"); // alternate screen
    vt.advance(b"\x1b[?1000h"); // report mouse clicks
    vt.advance(b"\x1b[?1006h"); // SGR encoding

    assert!(vt.in_alt_screen());
    assert!(vt.wants_mouse());
}
