//! What the host terminal can do, asked once at startup.
//!
//! `hc-tabs` wraps every frame in `CSI ? 2026 h` … `CSI ? 2026 l` (synchronized
//! output) so a frame reaches the screen whole instead of row by row. Windows
//! Terminal implements it; `conhost.exe` and a standalone `OpenConsole.exe` do not
//! even answer the question, and simply ignore the markers.
//!
//! The probe is DECRQM: write `CSI ? 2026 $ p` and the host answers
//! `CSI ? 2026 ; Ps $ y` on its own input stream. Because that answer arrives as if
//! the user had typed it, two rules follow:
//!
//! * The probe runs inside the input thread that already owns stdin. A second
//!   reader would take the user's keystrokes, and a blocking read before the loop
//!   would swallow them.
//! * The bytes of the answer must be **consumed**, not forwarded. Left to travel as
//!   input they reach the program in the pane, which would see a literal
//!   `[?2026;2$y` appear on its command line.
//!
//! Only bytes that could still be the head of that reply are held, and holding ends
//! the moment the stream shows something else. A host that answers late is still
//! answered: the probe has no deadline, because giving up would be the very thing
//! that puts a late reply on the pane's command line.
//!
//! The default is *supported*, not the other way around. A host that does not
//! implement 2026 ignores the markers, so sending them costs twelve bytes per frame
//! and nothing else; a host that does implement it and is wrongly assumed not to
//! loses the whole point of the markers. Only an explicit "not recognized" answer
//! turns them off.

use std::io::{self, Write};

use crossterm::event::{Event, KeyCode, KeyEventKind};

/// The DECRQM query for mode 2026.
pub const QUERY_SYNC_OUTPUT: &[u8] = b"\x1b[?2026$p";

/// The head every reply starts with, up to and including the `;`.
const HEAD: &[u8] = b"\x1b[?2026;";

/// How many digits of the DECRPM value are buffered before the reply is written off.
///
/// The value is a single digit in practice (`0`-`4`); four leaves room for a host
/// that pads it. Without a bound the buffer would grow for as long as a broken host
/// kept sending digits, one allocation per event.
const MAX_DIGITS: usize = 4;

/// Environment variable that forces the answer instead of asking.
///
/// The probe can only be exercised in a real terminal, so this is also what lets a
/// human compare the two behaviours by eye: `HC_TABS_SYNC2026=0` turns the markers
/// off in a host that supports them. A forced value wins over the host's answer.
pub const SYNC_ENV: &str = "HC_TABS_SYNC2026";

/// Whether the host reported mode 2026 as usable, from `raw` when it says so.
///
/// `None` means "ask the host", which is the normal path.
pub fn forced_sync_output(raw: Option<&str>) -> Option<bool> {
    match raw.map(str::trim) {
        Some("0") | Some("off") | Some("false") | Some("no") => Some(false),
        Some("1") | Some("on") | Some("true") | Some("yes") => Some(true),
        _ => None,
    }
}

/// The DECRPM value in a reply, read as "the host implements the mode".
///
/// Ps is `1` set, `2` reset, `3` permanently set, `4` permanently reset, `0` mode not
/// recognized. Both "set" and "reset" mean the mode exists, so only `0` and `4` mean
/// the host would ignore the markers.
fn value_means_supported(value: &[u8]) -> bool {
    !matches!(value, b"0" | b"4")
}

/// The byte a key event contributes to the reply buffer.
///
/// Crossterm decodes the host's answer as key presses, so the sequence has to be
/// reassembled from them. Anything that is not a printable byte is dropped, which
/// keeps a keystroke the user types during the probe from pushing a control code
/// into the middle of a half-received sequence.
pub fn reply_byte(event: &Event) -> Option<u8> {
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match key.code {
        KeyCode::Esc => Some(0x1b),
        KeyCode::Char(c) if (c as u32) < 0x80 => Some(c as u8),
        _ => None,
    }
}

/// What the input thread has to do with an event the probe looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Not the host's answer: hand this event to the app, unchanged. A byte may still
    /// be held by an earlier event, and this one is not part of it.
    Forward,
    /// The stream stopped looking like the answer: hand these to the app, in order.
    ///
    /// Everything the probe had taken comes back here, including the event that broke
    /// the sequence, so holding a byte can never cost the user a keystroke.
    Release(Vec<Event>),
    /// Part of the answer, and now taken: the app must not see it.
    Consumed,
    /// The answer is complete.
    Answer(bool),
}

/// Collects the host's answer while the window is otherwise starting up.
pub struct Probe {
    /// Bytes taken from the input stream that may still become the answer.
    pending: Vec<u8>,
    /// The events those bytes came from, one for one.
    ///
    /// Kept beside the bytes instead of rebuilt from them: a `Char` event can carry
    /// `CONTROL` or `ALT`, and a byte cannot, so reconstructing would hand back a
    /// `Ctrl+C` as a plain `c` -- text where the pane expected a control byte.
    held: Vec<Event>,
    /// True once the answer arrived. Nothing is watched after that.
    answered: bool,
}

impl Default for Probe {
    fn default() -> Self {
        Self::new()
    }
}

impl Probe {
    pub fn new() -> Self {
        Self {
            pending: Vec::with_capacity(16),
            held: Vec::with_capacity(16),
            answered: false,
        }
    }

    /// Ask the host, on the stream the frames go to.
    ///
    /// Best effort: a host that cannot be asked is treated as not answering, and
    /// that leaves the default in place.
    pub fn ask(out: &mut impl Write) -> io::Result<()> {
        out.write_all(QUERY_SYNC_OUTPUT)?;
        out.flush()
    }

    /// One input event, and what to do with it.
    ///
    /// Callers pass every event they read and hand over what comes back in
    /// [`Outcome::Forward`] or [`Outcome::Release`]. A byte is only held while it could
    /// still be the start of `CSI ? 2026 ;`. When the stream says otherwise, everything
    /// held is returned in order, including the byte that broke the sequence, so the
    /// user never loses a keystroke -- not even an `Escape` on a host that never
    /// answers.
    pub fn feed(&mut self, event: &Event) -> Outcome {
        if self.answered {
            return Outcome::Forward;
        }

        let Some(byte) = reply_byte(event) else {
            return Outcome::Forward;
        };

        // Nothing but an `Escape` can start the head, so an ordinary key pressed while
        // nothing is held is never spent on the probe.
        if self.pending.is_empty() && byte != 0x1b {
            return Outcome::Forward;
        }

        self.pending.push(byte);
        self.held.push(event.clone());

        if self.pending.len() <= HEAD.len() {
            if HEAD.starts_with(&self.pending) {
                return Outcome::Consumed;
            }
        } else {
            let tail = &self.pending[HEAD.len()..];
            match classify(tail) {
                Tail::Partial => return Outcome::Consumed,
                Tail::Complete(digits) => {
                    let supported = value_means_supported(&tail[..digits]);
                    self.answered = true;
                    self.pending.clear();
                    self.held.clear();
                    return Outcome::Answer(supported);
                }
                Tail::Broken => {}
            }
        }

        // Not the reply after all. Give back everything up to the last byte that could
        // still open a new head: that is what keeps a reply arriving right after a held
        // `Escape` from being flushed into the pane byte by byte.
        // The empty suffix always matches, so it is excluded: the question is where a
        // *real* head could start, not whether the buffer can be abandoned.
        let keep = (0..self.pending.len())
            .rev()
            .find(|&at| HEAD.starts_with(&self.pending[at..]))
            .unwrap_or(self.pending.len());
        self.pending.drain(..keep);
        Outcome::Release(self.held.drain(..keep).collect())
    }
}

enum Tail {
    /// Digits, or digits and the `$`: the reply is still arriving.
    Partial,
    /// A complete `digits $ y`, with the number of digits.
    Complete(usize),
    /// Not this protocol.
    Broken,
}

fn classify(tail: &[u8]) -> Tail {
    let digits = tail.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > MAX_DIGITS {
        return Tail::Broken;
    }
    match &tail[digits..] {
        [] | [b'$'] => Tail::Partial,
        [b'$', b'y'] => Tail::Complete(digits),
        _ => Tail::Broken,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyModifiers};

    const ESC: char = '\u{1b}';

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn event_for(c: char) -> Event {
        if c == ESC {
            key(KeyCode::Esc)
        } else {
            key(KeyCode::Char(c))
        }
    }

    /// Drive `text` one key per byte.
    ///
    /// Returns what reached the app, as characters, and the last answer the probe
    /// produced: the pane sees the first, the renderer the second.
    fn drive(probe: &mut Probe, text: &str) -> (String, Option<bool>) {
        let mut reached = String::new();
        let mut answer = None;
        for c in text.chars() {
            match probe.feed(&event_for(c)) {
                Outcome::Forward => reached.push(c),
                Outcome::Release(events) => {
                    for event in events {
                        match event {
                            Event::Key(k) if k.code == KeyCode::Esc => reached.push(ESC),
                            Event::Key(KeyEvent { code: KeyCode::Char(ch), .. }) => reached.push(ch),
                            _ => reached.push('?'),
                        }
                    }
                }
                Outcome::Consumed => {}
                Outcome::Answer(value) => answer = Some(value),
            }
        }
        (reached, answer)
    }

    /// The answer `prefix` then `text` leads to, if any.
    fn answer_of(prefix: &str, text: &str) -> Option<bool> {
        let mut probe = Probe::new();
        drive(&mut probe, prefix);
        drive(&mut probe, text).1
    }

    /// The characters that reached the app while `text` was driven.
    fn reached(text: &str) -> String {
        drive(&mut Probe::new(), text).0
    }

    #[test]
    fn a_granting_reply_is_read_as_supported() {
        // What Windows Terminal 1.25 sends.
        assert_eq!(answer_of("", "\x1b[?2026;2$y"), Some(true));
        assert_eq!(answer_of("", "\x1b[?2026;1$y"), Some(true));
        assert_eq!(answer_of("", "\x1b[?2026;3$y"), Some(true));
    }

    #[test]
    fn a_refusing_reply_is_read_as_unsupported() {
        // What Alacritty answers: the mode exists in the grammar, not in the host.
        assert_eq!(answer_of("", "\x1b[?2026;0$y"), Some(false));
        assert_eq!(answer_of("", "\x1b[?2026;4$y"), Some(false));
    }

    #[test]
    fn a_half_received_reply_is_not_an_answer() {
        // A slow host must never be read as a refusal: that would cost the markers for
        // the whole session.
        for partial in [
            "\x1b",
            "\x1b[",
            "\x1b[?",
            "\x1b[?2026",
            "\x1b[?2026;",
            "\x1b[?2026;2",
            "\x1b[?2026;2$",
        ] {
            assert_eq!(answer_of("", partial), None, "partial {partial:?} was read as an answer");
        }
        assert_eq!(answer_of("", "\x1b[?2025;2$y"), None, "another mode is not this one");
        assert_eq!(answer_of("", "\x1b[?2026;2y"), None, "wrong final byte");
    }

    #[test]
    fn the_probe_takes_the_whole_reply_and_never_forwards_a_byte_of_it() {
        let (text, answer) = drive(&mut Probe::new(), "\x1b[?2026;2$y");

        // The bytes are the probe's, not the user's: forwarded, they would reach the
        // program in the pane as a literal command line.
        assert!(text.is_empty(), "a reply byte reached the app: {text:?}");
        assert_eq!(answer, Some(true));
    }

    #[test]
    fn a_keystroke_is_only_held_while_it_could_start_a_reply() {
        // Ordinary typing never touches the probe.
        assert_eq!(reached("abq12"), "abq12");

        // An Escape is held, because it may be the head of the reply.
        let mut probe = Probe::new();
        assert_eq!(probe.feed(&key(KeyCode::Esc)), Outcome::Consumed);
        // The key that rules the reply out brings the Escape back with it, in order:
        // nothing the user typed is lost.
        assert_eq!(drive(&mut probe, "a").0, "\u{1b}a");
    }

    #[test]
    fn a_released_keystroke_keeps_its_modifiers() {
        // The bytes cannot express a modifier, so the probe has to keep the events
        // themselves: handed back as bytes, `Ctrl+C` would reach the pane as a plain
        // `c` -- text where a control byte was meant.
        let mut probe = Probe::new();
        assert_eq!(probe.feed(&key(KeyCode::Esc)), Outcome::Consumed);

        let ctrl_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        match probe.feed(&ctrl_c) {
            Outcome::Release(events) => {
                assert_eq!(events.len(), 2, "the held Escape and the key that broke it");
                assert_eq!(events[0], key(KeyCode::Esc));
                match &events[1] {
                    Event::Key(k) => {
                        assert_eq!(k.code, KeyCode::Char('c'));
                        assert!(
                            k.modifiers.contains(KeyModifiers::CONTROL),
                            "the breaking key lost CONTROL"
                        );
                    }
                    other => panic!("expected a key event, got {other:?}"),
                }
            }
            other => panic!("expected a Release, got {other:?}"),
        }
    }

    #[test]
    fn an_escape_is_never_swallowed_once_the_host_is_silent() {
        // A host that never answers leaves the probe watching for the whole session, so
        // this is the case that matters: every Escape has to come back, not just the
        // first one.
        let mut probe = Probe::new();
        for round in 0..3 {
            assert_eq!(probe.feed(&key(KeyCode::Esc)), Outcome::Consumed, "round {round}");
            assert_eq!(drive(&mut probe, "x").0, "\u{1b}x", "round {round} lost the Escape");
        }
    }

    #[test]
    fn a_reply_arriving_behind_a_held_escape_is_still_consumed() {
        // The head can straddle the user's Escape: the reply starts while the probe is
        // still holding it, and only the user's byte may come back.
        let mut probe = Probe::new();
        assert_eq!(probe.feed(&key(KeyCode::Esc)), Outcome::Consumed);

        let (text, answer) = drive(&mut probe, "\x1b[?2026;2$y");
        assert_eq!(text, "\u{1b}", "only the user's Escape may reach the pane");
        assert_eq!(answer, Some(true));
    }

    #[test]
    fn a_broken_capture_does_not_retire_the_probe() {
        // The reply that matters can arrive after noise, and a probe that gave up would
        // let it be typed into the pane instead of consuming it.
        let mut probe = Probe::new();
        drive(&mut probe, "\x1b[?2026;x");

        let (text, answer) = drive(&mut probe, "\x1b[?2026;0$y");
        assert!(text.is_empty(), "a late reply was typed into the pane: {text:?}");
        assert_eq!(answer, Some(false));
    }

    #[test]
    fn a_late_reply_still_arrives_after_a_silent_host() {
        // There is no deadline on purpose: giving up is what puts a late answer on the
        // pane's command line. The only probe that retires is a completed one.
        let mut probe = Probe::new();
        for i in 0..50 {
            let c = char::from(b'a' + (i % 26));
            assert_eq!(probe.feed(&event_for(c)), Outcome::Forward);
        }
        assert_eq!(drive(&mut probe, "\x1b[?2026;1$y").1, Some(true));
    }

    #[test]
    fn a_runaway_value_is_written_off_instead_of_buffered() {
        let mut probe = Probe::new();
        drive(&mut probe, "\x1b[?2026;");
        // Past MAX_DIGITS the run is not a DECRPM value: what was held is released
        // rather than growing without a bound.
        for c in ['1', '2', '3', '4'] {
            assert_eq!(probe.feed(&event_for(c)), Outcome::Consumed);
        }
        match probe.feed(&event_for('5')) {
            Outcome::Release(events) => {
                assert_eq!(events.len(), 13, "the whole run comes back, in order")
            }
            other => panic!("expected a Release, got {other:?}"),
        }
        assert!(probe.pending.is_empty(), "the byte buffer was not dropped");
        assert!(probe.held.is_empty(), "the events were not dropped with their bytes");
    }

    #[test]
    fn the_probe_ignores_what_is_not_a_printable_key() {
        // The assertion is on the byte, not on the final outcome: if any of these
        // contributed one, the reply would be corrupted.
        assert_eq!(reply_byte(&Event::Resize(80, 24)), None);
        assert_eq!(reply_byte(&Event::FocusGained), None);
        assert_eq!(reply_byte(&key(KeyCode::Left)), None);
        assert_eq!(reply_byte(&key(KeyCode::Char('é'))), None);
        assert_eq!(reply_byte(&key(KeyCode::Char('9'))), Some(b'9'));
        assert_eq!(reply_byte(&key(KeyCode::Esc)), Some(0x1b));
    }

    #[test]
    fn the_override_says_what_it_means_and_nothing_else() {
        assert_eq!(forced_sync_output(Some("0")), Some(false));
        assert_eq!(forced_sync_output(Some(" off ")), Some(false));
        assert_eq!(forced_sync_output(Some("1")), Some(true));
        assert_eq!(forced_sync_output(Some("true")), Some(true));
        assert_eq!(forced_sync_output(Some("maybe")), None, "ask the host instead");
        assert_eq!(forced_sync_output(None), None);
    }
}
