//! The native skin the classic console gets, and the decisions behind it.
//!
//! Everything here is the pure part: which host gets the skin, what it asks of the
//! font, and which bits of the console mode it is allowed to touch. The calls that
//! change a real window are not exercised here — they would repaint the console
//! `cargo test` is running in.

use alacritty_terminal::vte::ansi::Rgb;
use hc_tabs::hostwin::{self, FACE_NAME, FONT_HEIGHT};

const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
const ENABLE_WRAP_AT_EOL_OUTPUT: u32 = 0x0002;
const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;
const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;

/// A host with no `WT_SESSION` is `conhost.exe`: it draws its own window, so the
/// font and the shade are hc-tabs' to set.
#[test]
fn a_classic_console_gets_the_native_skin() {
    assert!(hostwin::native_from(None, None));
    assert!(
        hostwin::native_from(Some(""), None),
        "an empty variable is not a host claiming the window"
    );
}

/// Windows Terminal owns its font and its opacity: writing them from the client
/// would fight the user's settings.
#[test]
fn windows_terminal_keeps_its_own_skin() {
    assert!(!hostwin::native_from(Some("{a1b2}"), None));
}

/// The knob overrides the detection in both directions, so a human can see what
/// the skin changes without editing a `.lnk`.
#[test]
fn the_knob_forces_either_behaviour() {
    assert!(!hostwin::native_from(None, Some("0")));
    assert!(!hostwin::native_from(None, Some("off")));
    assert!(hostwin::native_from(Some("{a1b2}"), Some("1")));
    assert!(hostwin::native_from(Some("{a1b2}"), Some(" on ")));
}

/// A value that is neither on nor off is a typo: the host decides, exactly as if
/// the variable were absent.
#[test]
fn an_unreadable_value_leaves_the_automatic_answer() {
    assert!(hostwin::native_from(None, Some("maybe")));
    assert!(!hostwin::native_from(Some("{a1b2}"), Some("maybe")));
}

/// The face and the size are the ones the measurement asked for: a classic
/// console only offers fonts Windows lists for it, and 17 px is the height that
/// keeps the 118x29 grid inside a 1080p screen.
#[test]
fn the_font_request_is_the_one_asked_for() {
    assert_eq!(FACE_NAME, "JetBrainsMono NF");
    assert_eq!(FONT_HEIGHT, 17);
}

/// The console API takes a fixed 32-unit buffer, NUL-terminated: a name that kept
/// the punctuation after the terminator would be read as part of the face.
#[test]
fn the_face_name_is_nul_terminated_and_fits() {
    let face = hostwin::wide_face(FACE_NAME);
    let text: Vec<u16> = face.iter().copied().take_while(|unit| *unit != 0).collect();
    assert_eq!(
        String::from_utf16(&text).expect("the face is valid UTF-16"),
        FACE_NAME
    );
    assert_eq!(face[FACE_NAME.len()], 0, "the name ends in a NUL");
    assert!(
        face[FACE_NAME.len() + 1..].iter().all(|unit| *unit == 0),
        "nothing follows the terminator"
    );

    let long = "x".repeat(64);
    let truncated = hostwin::wide_face(&long);
    assert_eq!(truncated[..31], [b'x' as u16; 31]);
    assert_eq!(truncated[31], 0, "a name that does not fit is still terminated");
}

/// Clearing quick edit without `ENABLE_EXTENDED_FLAGS` is ignored by the console,
/// and clearing it must not disturb the bits crossterm and the VT input need.
#[test]
fn the_quick_edit_bit_is_cleared_and_the_others_survive() {
    let mode = ENABLE_PROCESSED_OUTPUT
        | ENABLE_WRAP_AT_EOL_OUTPUT
        | ENABLE_QUICK_EDIT_MODE
        | ENABLE_VIRTUAL_TERMINAL_INPUT;

    let cleared = hostwin::mode_without_quick_edit(mode);

    assert_eq!(cleared & ENABLE_QUICK_EDIT_MODE, 0, "the click no longer selects");
    assert_eq!(
        cleared & ENABLE_EXTENDED_FLAGS,
        ENABLE_EXTENDED_FLAGS,
        "the console needs the extended flags for the bit to take effect"
    );
    assert_eq!(
        cleared & !ENABLE_EXTENDED_FLAGS,
        mode & !ENABLE_QUICK_EDIT_MODE,
        "no other bit moves"
    );
    assert_eq!(
        hostwin::mode_without_quick_edit(cleared),
        cleared,
        "applying it twice changes nothing"
    );
}

/// A layered window loses ClearType and dims the glyphs with the background, so
/// the opaque window is the default and nothing is shaded unless asked.
#[test]
fn transparency_is_off_unless_asked_for() {
    assert_eq!(hostwin::alpha_from(None), None);
    assert_eq!(
        hostwin::alpha_from(Some("")),
        None,
        "an empty placeholder is not a request"
    );
    assert_eq!(hostwin::alpha_from(Some("   ")), None);
}

/// The opt-in takes the alpha byte as given, so the shade is the one asked for.
#[test]
fn the_shade_uses_the_asked_alpha() {
    assert_eq!(hostwin::alpha_from(Some("232")), Some(232));
    assert_eq!(hostwin::alpha_from(Some(" 200 ")), Some(200));
    assert_eq!(hostwin::alpha_from(Some("1")), Some(1));
    assert_eq!(hostwin::alpha_from(Some("254")), Some(254));
}

/// A window can be neither invisible nor opaque-but-layered: both ends of the
/// range mean no shade, and anything unreadable is a typo, not a shade.
#[test]
fn an_alpha_out_of_range_is_not_a_shade() {
    assert_eq!(hostwin::alpha_from(Some("0")), None, "invisible");
    assert_eq!(hostwin::alpha_from(Some("255")), None, "already opaque");
    assert_eq!(hostwin::alpha_from(Some("256")), None, "past the byte");
    assert_eq!(hostwin::alpha_from(Some("-1")), None);
    assert_eq!(hostwin::alpha_from(Some("abc")), None);
    assert_eq!(hostwin::alpha_from(Some("91%")), None, "a number, not a percent");
}

/// The console's own default background is what shows in the pixels the window keeps
/// under the last row: with a preset set it has to be the same shade. `COLORREF` is
/// BGR, so #181721 becomes 0x00211718 and a swapped byte would paint the wrong colour.
#[test]
fn the_default_background_is_bgr() {
    let shade = hostwin::default_background(Some(Rgb {
        r: 0x18,
        g: 0x17,
        b: 0x21,
    }));
    assert_eq!(shade, Some(0x0021_1718), "blue in the high byte");
}

/// Without a preset the console keeps its own colour: the shade is the user's, not
/// this client's to choose.
#[test]
fn no_shade_leaves_the_default_background_alone() {
    assert_eq!(hostwin::default_background(None), None);
}

