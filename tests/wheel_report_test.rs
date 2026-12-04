use hc_tabs::{sgr_mouse, sgr_wheel, x10_wheel};

#[test]
fn wheel_reports_are_sgr_mouse_events() {
    assert_eq!(sgr_wheel(1, 1, true, false), b"\x1b[<64;1;1M".to_vec());
    assert_eq!(sgr_wheel(40, 12, false, false), b"\x1b[<65;40;12M".to_vec());
    assert_eq!(sgr_wheel(7, 3, true, true), b"\x1b[<68;7;3M".to_vec());
    assert_eq!(sgr_wheel(0, 0, false, true), b"\x1b[<69;1;1M".to_vec());
}

/// Panes that report the mouse without asking for SGR still get a real wheel
/// event instead of PageUp/PageDown, and X10 fields are value+32.
#[test]
fn legacy_x10_wheel_reports_are_encoded_with_offset_32() {
    assert_eq!(x10_wheel(1, 1, true, false), vec![0x1b, b'[', b'M', 96, 33, 33]);
    assert_eq!(x10_wheel(10, 5, false, false), vec![0x1b, b'[', b'M', 97, 42, 37]);
    // Shift adds 4 to the button code; 64 + 4 + 32 = 100.
    assert_eq!(x10_wheel(1, 1, true, true), vec![0x1b, b'[', b'M', 100, 33, 33]);
    // Coordinates clamp at 223 (255 - 32) instead of wrapping.
    assert_eq!(x10_wheel(400, 400, false, false)[4], 255);
    assert_eq!(x10_wheel(400, 400, false, false)[5], 255);
}

/// Clicks inside a mouse-aware pane are forwarded as SGR button events, so the
/// program can press its own buttons and switch its own tabs.
#[test]
fn clicks_are_sgr_button_events() {
    // Press, motion while held, release.
    assert_eq!(sgr_mouse(5, 9, 0, false, false), b"\x1b[<0;5;9M".to_vec());
    assert_eq!(sgr_mouse(5, 9, 32, false, false), b"\x1b[<32;5;9M".to_vec());
    assert_eq!(sgr_mouse(5, 9, 0, true, false), b"\x1b[<0;5;9m".to_vec());
    // Shift is +4, and coordinates clamp to 1 instead of 0.
    assert_eq!(sgr_mouse(0, 0, 0, false, true), b"\x1b[<4;1;1M".to_vec());
}
