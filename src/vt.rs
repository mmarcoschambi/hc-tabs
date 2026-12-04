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
/// worst case: 2000 lines is about 10 MB on a full-width window and 1-3 MB on a
/// typical one. It used to be 5000 for the single shared emulator; with up to
/// `panes::MAX_LIVE_PANES` terminals resident the same number would have cost
/// five times the RAM for history nobody scrolls to.
pub const SCROLLBACK_LINES: usize = 2000;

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
            scrolling_history: SCROLLBACK_LINES,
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
            scrolling_history: SCROLLBACK_LINES,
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
        let mut content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        content.display_iter.any(|cell| {
            cell.point.line.0 + offset == screen_line && cell.flags.contains(Flags::WRAPLINE)
        })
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
}

