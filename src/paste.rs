//! What a paste becomes on its way to the program in the pane.
//!
//! Two protocols, and the difference is not cosmetic:
//!
//! * A program that turned on bracketed paste (`CSI ? 2004 h`, which this client sees
//!   as `TermMode::BRACKETED_PASTE` on the pane's own emulator) receives the text
//!   between `CSI 200 ~` and `CSI 201 ~`, with line breaks as `LF`. It can then tell a
//!   pasted line break from a typed `Enter`, which is the whole point: a pasted block
//!   lands as a block instead of being executed line by line.
//! * A program that did not ask gets the text with line breaks as `CR`, which is the
//!   keystroke for `Enter`, exactly as Windows Terminal and Alacritty do it.
//!
//! The markers must therefore follow the mode and nothing else. Wrapping a program
//! that never asked leaves the eight bytes `[200~` and `[201~` on its command line,
//! which is what a pasted block looks like when it arrives corrupted.

/// The bytes to write to the pane's stream for `text`.
    ///
/// `bracketed` is the pane's own answer: it comes from
/// `TermMode::BRACKETED_PASTE` on the emulator of the tab in front, never from a
/// guess about the text.
pub fn payload(text: &str, bracketed: bool) -> Vec<u8> {
    let mut payload = Vec::with_capacity(text.len() + 12);
    if bracketed {
        payload.extend_from_slice(b"\x1b[200~");
        // Inside bracketed paste a line break is a line break, not Enter.
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        payload.extend_from_slice(normalized.as_bytes());
        payload.extend_from_slice(b"\x1b[201~");
    } else {
        // Without the mode there is no way to say "this is a paste": every line break
        // is an Enter, and the program will treat it as one.
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        payload.extend_from_slice(normalized.as_bytes());
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bracketed_paste_is_wrapped_and_keeps_its_line_breaks() {
        let out = payload("fn main() {\r\n    one();\n    two();\r}\n", true);
        let text = String::from_utf8(out).expect("utf-8");

        assert!(text.starts_with("\x1b[200~"), "no opening marker: {text:?}");
        assert!(text.ends_with("\x1b[201~"), "no closing marker: {text:?}");
        assert_eq!(
            text.trim_start_matches("\x1b[200~").trim_end_matches("\x1b[201~"),
            "fn main() {\n    one();\n    two();\n}\n",
            "inside bracketed paste every break has to be LF, or the program sees Enters"
        );
    }

    #[test]
    fn a_plain_paste_carries_no_marker_at_all() {
        // The bug this pins: a program that never asked for bracketed paste used to get
        // the markers anyway as soon as the text had a line break, so the block arrived
        // with `[200~` in front of it and `[201~` behind it.
        let out = payload("one\ntwo\n", false);
        let text = String::from_utf8(out).expect("utf-8");

        assert!(!text.contains("200"), "a marker leaked into a plain paste: {text:?}");
        assert_eq!(text, "one\rtwo\r", "every break has to be an Enter");
    }

    #[test]
    fn every_kind_of_line_break_becomes_the_same_thing() {
        // CRLF from Windows, CR from an old macro, LF from a Unix file: same input.
        // Two breaks in a row stay two breaks, because they are two Enters.
        assert_eq!(payload("a\r\nb\r\rc\nd", false), b"a\rb\r\rc\rd".to_vec());
        assert_eq!(
            payload("a\r\nb\r\rc\nd", true),
            b"\x1b[200~a\nb\n\nc\nd\x1b[201~".to_vec()
        );
    }

    #[test]
    fn a_single_line_is_the_same_bytes_either_way() {
        // No line break means nothing to normalize, and the markers around one line are
        // still the mode's business: this pins that they are not added for short text.
        assert_eq!(payload("cargo test", false), b"cargo test".to_vec());
        assert_eq!(payload("cargo test", true), b"\x1b[200~cargo test\x1b[201~".to_vec());
    }

    #[test]
    fn an_empty_paste_writes_nothing_a_program_could_be_confused_by() {
        assert_eq!(payload("", false), Vec::<u8>::new());
        assert_eq!(payload("", true), b"\x1b[200~\x1b[201~".to_vec());
    }

    #[test]
    fn the_text_itself_is_never_altered_beyond_line_breaks() {
        // Tabs, trailing spaces and indentation are what makes pasted code work.
        let code = "\tif x {\n\t\t y();  \n\t}\n";
        assert_eq!(payload(code, false), "\tif x {\r\t\t y();  \r\t}\r".as_bytes().to_vec());
    }
}
