//! ANSI payload size regression tests for the viewport renderer.
//!
//! The renderer used to re-emit the full SGR state (reset, flags, foreground,
//! background) for every single cell. A plain text frame therefore cost ~15
//! bytes of escapes per character — escapes that ConPTY and Windows Terminal
//! parse again in their VT state machine, and the reason scrolling and
//! streaming felt heavy. These tests pin a same-styled run to one escape block
//! plus one byte per character, and pin that a real style change still emits
//! its own escape.

use std::sync::mpsc::channel;

use hc_tabs::render::{Renderer, TabBarPosition};
use hc_tabs::vt::VtEmulator;

const COLS: u16 = 40;
const ROWS: u16 = 5;
/// The tab bar occupies row 1, so the viewport starts on row 2.
const FIRST_TERM_ROW: u16 = 2;

/// Render one frame with no tabs and no sidebar, and return it as text.
fn frame_for(input: &str) -> String {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, ROWS - 1, tx);
    vt.advance(input.as_bytes());

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &[], None, COLS, ROWS, false, None)
        .expect("render");
    String::from_utf8_lossy(&out).into_owned()
}

/// The escapes the frame emits for one terminal row, between the cursor moves
/// that start it and the next one.
fn viewport(frame: &str, row: u16) -> String {
    let start_marker = format!("\x1b[{row};1H");
    let end_marker = format!("\x1b[{};1H", row + 1);
    let start = frame
    // The first frame after an invalidate blanks every row and then paints
    // the content, so the row payload is the *last* move to it.
        .rfind(&start_marker)
        .unwrap_or_else(|| panic!("frame never positions the cursor on row {row}"));
    let rest = &frame[start + start_marker.len()..];
    match rest.find(&end_marker) {
        Some(end) => rest[..end].to_string(),
        None => rest.to_string(),
    }
}

/// Number of SGR (`ESC [ ... m`) sequences in a string.
fn sgr_count(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut count = 0;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{1b}' && i + 1 < chars.len() && chars[i + 1] == '[' {
            let mut j = i + 2;
            while j < chars.len() && chars[j] != 'm' && !chars[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j < chars.len() && chars[j] == 'm' {
                count += 1;
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }
    count
}

/// The frame with every CSI sequence removed: the characters a terminal shows.
fn visible(out: &str) -> String {
    let chars: Vec<char> = out.chars().collect();
    let mut text = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{1b}' && i + 1 < chars.len() && chars[i + 1] == '[' {
            let mut j = i + 2;
            while j < chars.len() && !chars[j].is_ascii_alphabetic() {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        text.push(chars[i]);
        i += 1;
    }
    text
}

/// A run of cells that all look the same must cost one escape block, not one
/// block per cell. The space in the middle is painted by the gap filler, which
/// must not force the style to be announced again.
#[test]
fn a_same_styled_run_emits_a_single_escape_block() {
    let out = frame_for("hello world");
    let row = viewport(&out, FIRST_TERM_ROW);

    assert_eq!(visible(&row), "hello world", "the text itself is still painted");
    assert!(
        row.contains("hello world"),
        "the 11 characters must be one contiguous run, not one escape block each: {:?}",
        row.escape_debug().to_string()
    );
    // One block before the run and the `ESC [ K` tail clear after it.
    assert_eq!(
        sgr_count(&row),
        2,
        "11 plain cells must share one escape sequence, got {} in a {} byte row: {:?}",
        sgr_count(&row),
        row.len(),
        row.escape_debug().to_string()
    );
    assert!(
        row.len() <= 32,
        "a plain 11 character row must cost one reset plus the text, got {} bytes: {:?}",
        row.len(),
        row.escape_debug().to_string()
    );
}

/// Extra characters of the same style must cost exactly one byte each.
#[test]
fn payload_grows_by_about_one_byte_per_plain_character() {
    let short = frame_for("abc").len();
    let long = frame_for("abcdefghijklmnop").len();
    // 13 extra characters. Each one is one byte; the row clear and the tail
    // clear are identical for both frames.
    assert!(
        long - short <= 20,
        "13 extra plain characters added {} bytes ({} -> {}); they must not add escapes",
        long.saturating_sub(short),
        short,
        long
    );
}

/// A styled run must still announce its attributes once, not once per cell.
#[test]
fn a_styled_run_announces_its_attribute_once() {
    let out = frame_for("\x1b[1mboldrun");
    let row = viewport(&out, FIRST_TERM_ROW);

    assert_eq!(visible(&row), "boldrun");
    assert_eq!(
        row.matches("\x1b[0;1m").count(),
        1,
        "one bold escape for the whole run: {:?}",
        row.escape_debug().to_string()
    );
}

/// Deduplication must not swallow a real style change: the escape for the new
/// style has to be emitted, in both directions.
#[test]
fn a_style_change_still_emits_its_escape() {
    let red_then_plain = frame_for("\x1b[31mA\x1b[0mB");
    let row = viewport(&red_then_plain, FIRST_TERM_ROW);
    assert_eq!(visible(&row), "AB", "both cells are still painted");
    assert_eq!(
        row.matches("\x1b[0;31m").count(),
        1,
        "the red cell announces its colour: {:?}",
        row.escape_debug().to_string()
    );
    let after_a = &row[row.find('A').expect("A is painted")..];
    assert!(
        sgr_count(&after_a[1..]) >= 1,
        "the plain cell after the red one must announce the return to defaults: {:?}",
        row.escape_debug().to_string()
    );

    let plain_then_red = frame_for("A\x1b[31mB");
    let row = viewport(&plain_then_red, FIRST_TERM_ROW);
    assert_eq!(visible(&row), "AB");
    assert_eq!(
        row.matches("\x1b[0;31m").count(),
        1,
        "the colour change is still announced: {:?}",
        row.escape_debug().to_string()
    );
    let after_a = &row[row.find('A').expect("A is painted")..];
    assert!(
        after_a[1..].contains("\x1b[0;31m"),
        "the red cell needs its escape before the glyph: {:?}",
        row.escape_debug().to_string()
    );
}
