use std::sync::mpsc::Sender;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

/// Scrollback lines a pane keeps.
///
/// Every live tab owns its own `Term`, so this is the multiplier of the pool's
/// worst case, and the only knob that moves the grid's floor: a `Cell` is 24
/// bytes, so at 118 columns a fully filled history costs 2.83 KB per line.
/// 500 lines is 1.42 MB per pane, against 5.48 MB at 2000 and 8.21 MB at 3000,
/// and `panes::MAX_LIVE_PANES` multiplies that.
///
/// The screen is the cheap half: 118x29 is 80 KB, and rows are only allocated as
/// a program writes. Almost the whole cost is accumulated history, and 2000 was
/// sized when one shared emulator held everything. The same number is also the
/// replay length this client asks the core for on every attach, so a shorter
/// history is also fewer bytes crossing the pipe each time a tab is revisited.
pub const SCROLLBACK_LINES: usize = 500;

/// Environment variable that overrides [`SCROLLBACK_LINES`] for one window.
///
/// The default is a compromise between cost and how far back `Shift+PageUp`
/// reaches, and the right point depends on the session: a wall of build output
/// wants history, eight tabs of short shells want the megabytes back. Everything
/// the pool spends on history is this number multiplied by `panes::MAX_LIVE_PANES`,
/// so the override is also the only way to try a value without a rebuild.
pub const HISTORY_ENV: &str = "HC_TABS_HISTORY";

/// The largest history [`HISTORY_ENV`] may ask for.
///
/// The override exists to shrink the pool, and it takes an explicit number from the
/// environment, so it needs a ceiling of its own: a typo (`HC_TABS_HISTORY=50000`)
/// would otherwise ask the core to replay 138 MB per pane, four times over.
pub const MAX_HISTORY_LINES: usize = 20_000;

/// The history a window keeps, from `HC_TABS_HISTORY` when it asks for a usable
/// number, otherwise [`SCROLLBACK_LINES`].
///
/// Read once and cached: every allocator of a `Term` asks for it, the value cannot
/// change under a running process, and re-reading the environment per pane would
/// only open the door to two panes of one window disagreeing.
pub fn scrollback_lines() -> usize {
    static RESOLVED: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *RESOLVED.get_or_init(|| resolve_history(std::env::var(HISTORY_ENV).ok().as_deref()))
}

/// [`scrollback_lines`] with the environment read already done.
///
/// Split out because the process environment is global and a test that sets it would
/// race every other test in the binary; this half is pure.
fn resolve_history(raw: Option<&str>) -> usize {
    raw.and_then(parse_history).unwrap_or(SCROLLBACK_LINES)
}

/// The line count `raw` asks for, when it is one.
///
/// Anything that is not a plain count inside `0..=MAX_HISTORY_LINES` is refused
/// instead of clamped: a negative, a word, an empty string or a runaway number is a
/// typo, and silently painting it as 500 lines would hide which value actually ran.
/// Zero is accepted — no scrollback at all is a legitimate choice — and it is the
/// one case where the grid really does shrink to the screen.
pub fn parse_history(raw: &str) -> Option<usize> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let lines: usize = raw.parse().ok()?;
    (lines <= MAX_HISTORY_LINES).then_some(lines)
}

#[derive(Clone, Copy, Debug)]
pub struct TermSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
    fn last_column(&self) -> Column {
        Column(self.cols.saturating_sub(1))
    }
    fn bottommost_line(&self) -> Line {
        Line(self.rows as i32 - 1)
    }
}

/// Something the program inside a pane asked the client to do.
///
/// Every event names the terminal that produced it. With one emulator per live
/// tab, `PtyWrite` has to answer that pane's own stream channel and `Bell` has to
/// know whether *its* pane is the one on screen — a shared, active-pane-shaped
/// event was only correct while a single emulator existed.
pub enum VtEvent {
    PtyWrite(String, String),
    Bell(String),
    Title(String, String),
}

#[derive(Clone)]
pub struct ProxyListener {
    address: String,
    tx: Sender<VtEvent>,
}

impl EventListener for ProxyListener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(s) => {
                let _ = self.tx.send(VtEvent::PtyWrite(self.address.clone(), s));
            }
            Event::Bell => {
                let _ = self.tx.send(VtEvent::Bell(self.address.clone()));
            }
            Event::Title(t) => {
                let _ = self.tx.send(VtEvent::Title(self.address.clone(), t));
            }
            _ => {}
        }
    }
}

pub struct VtEmulator {
    pub term: Term<ProxyListener>,
    pub parser: Processor,
    pub size: TermSize,
    listener: ProxyListener,
    // Cell where the current drag started, so the copy is ordered top-down
    // regardless of the drag direction.
    sel_anchor: Option<Point>,
}

impl VtEmulator {
    /// A fresh emulator for the terminal `address` it belongs to.
    pub fn new(address: &str, cols: u16, rows: u16, tx: Sender<VtEvent>) -> Self {
        let size = TermSize {
            cols: cols as usize,
            rows: rows as usize,
        };
        let config = Config {
            scrolling_history: scrollback_lines(),
            ..Default::default()
        };
        let listener = ProxyListener {
            address: address.to_string(),
            tx,
        };
        let term = Term::new(config, &size, listener.clone());
        let parser = Processor::default();

        Self {
            term,
            parser,
            size,
            listener,
            sel_anchor: None,
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.size = TermSize {
            cols: cols as usize,
            rows: rows as usize,
        };
        self.term.resize(self.size);
    }

    pub fn advance(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }

        let was_scrolled = self.display_offset() > 0;
        for b in bytes {
            self.parser.advance(&mut self.term, *b);
        }

        // Snap back to the live view as soon as the program writes.
        //
        // Holding the scrollback position looked harmless, but an inline TUI
        // (Pi, OpenCode) keeps repainting regions of a screen it believes is
        // current: with the viewer parked in history, those repaints landed on
        // whatever the frozen view happened to show, mixing both. Reading
        // history is still possible while the program is quiet.
        if was_scrolled {
            self.term.scroll_display(Scroll::Bottom);
        }
    }

    /// The terminal this emulator listens for.
    pub fn address(&self) -> &str {
        &self.listener.address
    }

    pub fn reset_state(&mut self) {
        let config = Config {
            scrolling_history: scrollback_lines(),
            ..Default::default()
        };
        self.term = Term::new(config, &self.size, self.listener.clone());
        self.parser = Processor::default();
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.term.scroll_display(Scroll::Delta(lines as i32));
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.term.scroll_display(Scroll::Delta(-(lines as i32)));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn start_selection(&mut self, point: Point) {
        self.sel_anchor = Some(point);
        self.term.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    }

    /// Extends the drag to `point`.
    ///
    /// `Selection::update` keeps the side it is given, and alacritty swaps the
    /// anchors (not the sides) when the drag goes upwards. Passing `Side::Right`
    /// unconditionally therefore shifted the first column of the topmost line
    /// out of the copy, so an upwards drag lost one or two characters. Rebuild
    /// both anchors from the ordered points instead.
    pub fn update_selection(&mut self, point: Point) {
        let Some(anchor) = self.sel_anchor else {
            return;
        };
        let (top, bottom) = if point < anchor {
            (point, anchor)
        } else {
            (anchor, point)
        };
        let mut selection = Selection::new(SelectionType::Simple, top, Side::Left);
        selection.update(bottom, Side::Right);
        self.term.selection = Some(selection);
    }

    /// Whether the row at `screen_line` (0-based, from the top of the viewport)
    /// is continued in the next one.
    ///
    /// The terminal marks the last cell of such a row with `WRAPLINE`; a copy that
    /// stops there holds only the part that fitted on screen.
    pub fn row_wraps(&self, screen_line: i32) -> bool {
        // The terminal marks the last cell of a wrapped row with `WRAPLINE`, so one
        // cell answers this. Scanning `display_iter` compared every visible cell to
        // find that single flag, once per copied row.
        //
        // `display_iter` simply yielded nothing for a line outside the viewport.
        // Indexing the grid panics instead, and this binary aborts on a panic, so the
        // range is checked here.
        if screen_line < 0 || screen_line >= self.size.rows as i32 || self.size.cols == 0 {
            return false;
        }
        let grid = self.term.grid();
        let line = Line(screen_line - grid.display_offset() as i32);
        let column = Column(self.size.cols - 1);
        grid[line][column].flags.contains(Flags::WRAPLINE)
    }

    pub fn finish_selection(&mut self) -> Option<String> {
        let text = self.term.selection_to_string();
        self.term.selection = None;
        self.sel_anchor = None;
        text
    }

    #[allow(dead_code)]
    pub fn clear_selection(&mut self) {
        self.term.selection = None;
        self.sel_anchor = None;
    }

    /// True when the program in the pane asked for mouse reporting.
    pub fn wants_mouse(&self) -> bool {
        self.mouse_mode() && self.sgr_mouse()
    }

    /// True when the pane reports any mouse events (SGR or the legacy X10 form).
    pub fn mouse_mode(&self) -> bool {
        self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// True when the pane asked for the SGR mouse encoding instead of X10.
    pub fn sgr_mouse(&self) -> bool {
        self.term.mode().contains(TermMode::SGR_MOUSE)
    }

    pub fn in_alt_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Whether the program inside the pane wants the terminal cursor drawn.
    ///
    /// `DECTCEM` (`CSI ? 25 h/l`) belongs to the program, not to this client: a TUI
    /// that paints its own caret hides the terminal's, and a client that shows one
    /// anyway leaves two carets on the same cell — the block and the bar inside it.
    pub fn shows_cursor(&self) -> bool {
        self.term.mode().contains(TermMode::SHOW_CURSOR)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn emulator(cols: u16, rows: u16) -> VtEmulator {
        let (tx, rx) = channel();
        std::mem::forget(rx);
        VtEmulator::new("pane", cols, rows, tx)
    }

    #[test]
    fn row_wraps_outside_the_viewport_is_false_and_not_a_panic() {
        let mut vt = emulator(10, 3);
        vt.advance(b"hello");

        // A copy walking up from row 0 asks about -1, and a stale geometry asks about
        // the row after the viewport. Indexing the grid would panic, and a panic in
        // this binary aborts the client, so both answer false.
        assert!(!vt.row_wraps(-1));
        assert!(!vt.row_wraps(3));
        assert!(!vt.row_wraps(i32::MIN));
        assert!(!vt.row_wraps(i32::MAX));
    }

    #[test]
    fn a_single_column_pane_answers_row_wraps() {
        let vt = emulator(1, 1);
        assert!(!vt.row_wraps(0));
    }

    #[test]
    fn the_history_override_takes_a_plain_count() {
        assert_eq!(parse_history("0"), Some(0), "no scrollback is a choice");
        assert_eq!(parse_history("500"), Some(500));
        assert_eq!(parse_history("  1200  "), Some(1200), "surrounding space is not a typo");
        assert_eq!(parse_history(&MAX_HISTORY_LINES.to_string()), Some(MAX_HISTORY_LINES));
    }

    #[test]
    fn the_history_override_refuses_what_it_cannot_honour() {
        // Refused, not clamped: a value that cannot be read has to fall back to the
        // default so the number that ran is the one in the source.
        assert_eq!(parse_history(""), None);
        assert_eq!(parse_history("   "), None);
        assert_eq!(parse_history("-1"), None);
        assert_eq!(parse_history("1.5"), None);
        assert_eq!(parse_history("many"), None);
        assert_eq!(parse_history("1_000"), None);
        assert_eq!(
            parse_history(&(MAX_HISTORY_LINES + 1).to_string()),
            None,
            "the ceiling is what stops a typo from asking the core for hundreds of MB"
        );
        // A number too large for `usize` is a parse error, not a wrapped value.
        assert_eq!(parse_history("18446744073709551616"), None);
        assert_eq!(parse_history("99999999999999999999999999"), None);
    }

    #[test]
    fn a_window_without_the_override_keeps_the_default() {
        assert_eq!(resolve_history(None), SCROLLBACK_LINES);
        assert_eq!(resolve_history(Some("junk")), SCROLLBACK_LINES);
        assert_eq!(resolve_history(Some("120")), 120);
    }

    #[test]
    fn a_wrapped_row_still_reports_the_flag() {
        let mut vt = emulator(5, 3);
        // Five columns hold "abcde"; the sixth character continues on the next row and
        // the terminal marks the last cell of this one.
        vt.advance(b"abcdef");
        assert!(vt.row_wraps(0), "the first row wrapped into the second");
    }
}
