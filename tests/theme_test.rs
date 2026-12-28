//! The palette the client paints itself: the pane shade and the chrome.
//!
//! A cell a program left on the default background is the one place this client
//! can choose a shade without fighting the terminal's own theme, so the preset is
//! explicit and off by default. The chrome is the opposite: it always carries its
//! own truecolour, and it has to stay lighter than the console's own black or the
//! bars read as holes.

use std::sync::mpsc::channel;

use hc_tabs::protocol::types::Terminal;
use hc_tabs::render::{pane_bg_from, Renderer, TabBarPosition, TabItem};
use hc_tabs::vt::VtEmulator;

const COLS: u16 = 40;
const ROWS: u16 = 5;
/// The tab bar occupies row 1, so the viewport starts on row 2.
const FIRST_TERM_ROW: u16 = 2;

/// Render one frame with no tabs and no sidebar, with the shade the variable names.
fn frame_for(input: &str, shade: Option<&str>) -> String {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, ROWS - 1, tx);
    vt.advance(input.as_bytes());

    let mut renderer = Renderer::new(TabBarPosition::Top);
    renderer.pane_bg = pane_bg_from(shade);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &[], None, COLS, ROWS, false, None)
        .expect("render");
    String::from_utf8_lossy(&out).into_owned()
}

/// A terminal the bar can draw a card for.
fn terminal(address: &str) -> Terminal {
    serde_json::from_value(serde_json::json!({
        "address": address,
        "name": format!("shell-{address}"),
        "title": "",
        "state": "live",
        "labels": {},
    }))
    .expect("valid terminal json")
}

/// A frame with two tabs, the first one active, so the chrome shows both cards.
fn frame_with_tabs(shade: Option<&str>) -> String {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, ROWS - 1, tx);
    vt.advance(b"hello");

    let terminals: Vec<Terminal> = (0..2).map(|idx| terminal(&format!("t{idx}"))).collect();
    let tabs: Vec<TabItem> = terminals
        .iter()
        .enumerate()
        .map(|(idx, terminal)| TabItem {
            terminal,
            unread_alert: false,
            is_active: idx == 0,
        })
        .collect();

    let mut renderer = Renderer::new(TabBarPosition::Top);
    renderer.pane_bg = pane_bg_from(shade);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &tabs, None, COLS, ROWS, false, None)
        .expect("render");
    String::from_utf8_lossy(&out).into_owned()
}

/// The payload of one terminal row, between the cursor moves that bound it.
fn viewport(frame: &str, row: u16) -> String {
    let start_marker = format!("\x1b[{row};1H");
    let end_marker = format!("\x1b[{};1H", row + 1);
    let start = frame
        .rfind(&start_marker)
        .unwrap_or_else(|| panic!("frame never positions the cursor on row {row}"));
    let rest = &frame[start + start_marker.len()..];
    match rest.find(&end_marker) {
        Some(end) => rest[..end].to_string(),
        None => rest.to_string(),
    }
}

/// Three names, and nothing else: an unknown name or an rgb literal is a typo,
/// and the host's own background is what a typo leaves in place.
#[test]
fn the_shade_is_off_until_the_variable_names_one() {
    assert!(pane_bg_from(None).is_none());
    assert!(pane_bg_from(Some("")).is_none());
    assert!(pane_bg_from(Some("   ")).is_none());
    assert!(pane_bg_from(Some("default")).is_none(), "the way back to the host shade");
    assert!(
        pane_bg_from(Some("#181920")).is_none(),
        "a preset is named, not spelled in hex"
    );
    assert!(pane_bg_from(Some("obsidian")).is_none(), "an unknown name is not a shade");
    assert!(pane_bg_from(Some(" Charcoal ")).is_some(), "spacing and case do not matter");
    assert!(pane_bg_from(Some("SLATE")).is_some());
    assert!(pane_bg_from(Some("graphite")).is_some());
    assert!(pane_bg_from(Some("ROSE")).is_some());
}

/// Rosé Pine's base shifted towards violet: the preset reaches the frame as its
/// own colour, and it is the one this client offers for that theme.
#[test]
fn the_rose_preset_paints_its_own_violet() {
    let row = viewport(&frame_for("hello", Some("rose")), FIRST_TERM_ROW);
    assert!(
        row.contains("\x1b[0;48;2;31;25;36m"),
        "the violet base, #1F1924: {row:?}"
    );
}

/// A gap after a run that already rests in that shade needs no escape at all: the
/// space is filled in the style in effect and the next word continues it, which is
/// also what keeps the frame small.
#[test]
fn a_gap_after_default_text_keeps_the_shade() {
    let row = viewport(&frame_for("Para verlo", Some("charcoal")), FIRST_TERM_ROW);
    assert!(
        row.contains("Para verlo"),
        "the space is filled, not reset: {row:?}"
    );
    assert!(
        !row.contains("\x1b[0m "),
        "no reset into the host black before the space: {row:?}"
    );
}

/// After a styled run the gap does need the reset, and the reset has to put the
/// shade back before the space is written.
#[test]
fn a_gap_after_styled_text_resets_into_the_shade() {
    let row = viewport(
        &frame_for("\x1b[31mPara\x1b[0m verlo", Some("charcoal")),
        FIRST_TERM_ROW,
    );
    assert!(
        row.contains("\x1b[0m\x1b[48;2;24;25;32m "),
        "the reset restores the shade before the space: {row:?}"
    );
    assert!(
        !row.contains("\x1b[0m "),
        "never a reset into the host black: {row:?}"
    );
}

/// A hole wider than four columns is erased instead of padded, and the erase fills
/// with whatever background is in effect: it has to be ours.
#[test]
fn a_wide_gap_erases_with_the_shade() {
    // Two red columns, then a jump to column 8: five cells the frame never draws.
    let row = viewport(
        &frame_for("\x1b[31mab\x1b[0m\x1b[8Gcd", Some("charcoal")),
        FIRST_TERM_ROW,
    );
    assert!(
        row.contains("\x1b[0m\x1b[48;2;24;25;32m\x1b[K\x1b[2;8H"),
        "the fill of the hole carries the shade and then jumps: {row:?}"
    );
    assert!(
        row.contains("\x1b[2;8H"),
        "the row still jumps to the column it paints: {row:?}"
    );
}

/// The first frame after an invalidate blanks every row before painting it, and
/// that blank is what a freshly opened window shows.
#[test]
fn the_first_frame_clears_in_the_shade() {
    let frame = frame_for("hello", Some("charcoal"));
    assert!(
        frame.contains("\x1b[2;1H\x1b[0m\x1b[48;2;24;25;32m\x1b[K"),
        "the clear restores the shade before erasing: {frame:?}"
    );
}

/// The cells the program left default take the shade, and so does the erase that
/// closes the row: a reset before `ESC [ K` would otherwise fill with the host's
/// own background and leave a strip of the old colour at the end of every line.
#[test]
fn a_preset_paints_the_default_cells_and_the_erase() {
    let row = viewport(&frame_for("hello", Some("charcoal")), FIRST_TERM_ROW);
    assert!(
        row.contains("\x1b[48;2;24;25;32m"),
        "the run carries the shade: {row:?}"
    );
    assert!(
        row.contains("\x1b[0m\x1b[48;2;24;25;32m\x1b[K"),
        "the erase fills with it too: {row:?}"
    );
}

/// Without a name the row is exactly what it was: the reset, the erase, and no
/// background of our own anywhere in it.
#[test]
fn without_a_preset_the_row_erases_in_the_host_background() {
    let row = viewport(&frame_for("hello", None), FIRST_TERM_ROW);
    assert!(row.contains("\x1b[0m\x1b[K"), "the erase keeps the host shade: {row:?}");
    assert!(
        !row.contains("48;2;24;25;32") && !row.contains("48;2;30;32;41"),
        "nothing paints a shade: {row:?}"
    );
}

/// The bar used to paint `13;14;18`, which is darker than the console's own
/// default background: the strip read as a hole above the content.
#[test]
fn the_chrome_no_longer_sinks_into_conhost_black() {
    let frame = frame_for("hello", None);
    assert!(
        frame.contains("\x1b[48;2;31;29;46m"),
        "the bar paints Rosé Pine's surface"
    );
    assert!(
        !frame.contains("48;2;13;14;18"),
        "the near-black that read as a hole is gone"
    );
}

/// Rosé Pine's own steps, not tints of the console's black: the pane shade takes
/// one of the palette's three surfaces, byte for byte.
#[test]
fn the_rose_pine_steps_are_the_palette_values() {
    for (name, expected) in [
        ("base", (0x19, 0x17, 0x24)),
        ("surface", (0x1F, 0x1D, 0x2E)),
        ("overlay", (0x26, 0x23, 0x3A)),
    ] {
        let shade = pane_bg_from(Some(name)).unwrap_or_else(|| panic!("{name} is a shade"));
        assert_eq!(
            (shade.r, shade.g, shade.b),
            expected,
            "{name} is the value the theme ships"
        );
    }
}

/// The chrome is the same palette, or the bars read as a different application:
/// bar in base, inactive card in overlay, active card in the highlight step.
#[test]
fn the_chrome_carries_the_rose_pine_steps() {
    let frame = frame_with_tabs(None);
    assert!(
        frame.contains("\x1b[48;2;31;29;46m"),
        "the bar is surface #1F1D2E, one step above a #181721 pane"
    );
    assert!(
        frame.contains("\x1b[48;2;38;35;58m"),
        "an inactive card is overlay #26233A"
    );
    assert!(
        frame.contains("\x1b[48;2;64;61;82m"),
        "the active card is highlight med #403D52"
    );
}

/// The lifted shade pairs with the palette: an overlay pane under a base bar is
/// the step that stops the pane area reading as the console's near-black.
#[test]
fn the_overlay_preset_lifts_the_pane_out_of_the_console_black() {
    let row = viewport(&frame_with_tabs(Some("overlay")), FIRST_TERM_ROW);
    assert!(
        row.contains("\x1b[48;2;38;35;58m"),
        "the pane carries overlay: {row:?}"
    );
}


/// The reference the user named: `#181721`, a shade just under Rosé Pine's base, for
/// the pane that `overlay` had lifted too far.
#[test]
fn the_dusk_preset_is_the_reference_shade() {
    let shade = pane_bg_from(Some("dusk")).expect("dusk is a shade");
    assert_eq!(
        (shade.r, shade.g, shade.b),
        (0x18, 0x17, 0x21),
        "#181721, the value asked for"
    );
}
