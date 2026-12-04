//! Layout regression tests for the renderer.
//!
//! Two classes of bugs are covered here, both invisible to a type checker:
//!
//! 1. Wide glyphs. The renderer positions every cell with absolute escapes but
//!    then fills the "gap" to the next cell with spaces, assuming a cell always
//!    advances one column. A wide glyph advances two, so every wide character
//!    shifted the rest of the row one column right, and once the row passed the
//!    terminal width the overflow wrapped onto the next row.
//! 2. Erasing with spaces. Programs blank cells by writing spaces; skipping
//!    those cells left the previous glyphs visible.
//!
//! These tests replay the emitted escape stream into a tiny screen model and
//! assert where the text actually lands.

use std::sync::mpsc::channel;

use hc_tabs::render::{Renderer, TabBarPosition};
use hc_tabs::vt::VtEmulator;

const COLS: u16 = 20;
const ROWS: u16 = 5;
/// Tab bar occupies row 1, the terminal viewport starts at row 2.
const FIRST_TERM_ROW: u16 = 2;

fn char_width(ch: char) -> u16 {
    match ch {
        '\u{0}' => 0,
        // Wide glyphs used by the tests: CJK ideograph and an emoji.
        '日' | '🙂' => 2,
        _ => 1,
    }
}

struct Screen {
    cols: u16,
    cells: Vec<char>,
    row: u16,
    col: u16,
}

impl Screen {
    fn new() -> Self {
        Self {
            cols: COLS,
            cells: vec![' '; (COLS * ROWS) as usize],
            row: 1,
            col: 1,
        }
    }

    fn feed(&mut self, out: &str) {
        let chars: Vec<char> = out.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '\u{1b}' && i + 1 < chars.len() && chars[i + 1] == '[' {
                let mut j = i + 2;
                while j < chars.len() && !chars[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j >= chars.len() {
                    break;
                }
                let params: String = chars[i + 2..j].iter().collect();
                // Only cursor positioning moves text; SGR and mode toggles are ignored.
                if chars[j] == 'H' {
                    let mut parts = params.split(';');
                    self.row = parts
                        .next()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1)
                        .max(1);
                    self.col = parts
                        .next()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1)
                        .max(1);
                }
                i = j + 1;
                continue;
            }

            let ch = chars[i];
            let width = char_width(ch);
            if width > 0 {
                let index = ((self.row - 1) * self.cols + (self.col - 1)) as usize;
                if index < self.cells.len() {
                    self.cells[index] = ch;
                }
                if width == 2 && index + 1 < self.cells.len() {
                    self.cells[index + 1] = '\u{0}';
                }
                self.col += width;
            }
            i += 1;
        }
    }

    /// Visible text of a row. `\u{0}` marks the second half of a wide glyph,
    /// which occupies a column but is not a character of its own.
    fn line(&self, row: u16) -> String {
        let start = ((row - 1) * self.cols) as usize;
        self.cells[start..start + self.cols as usize]
            .iter()
            .filter(|c| **c != '\u{0}')
            .copied()
            .collect()
    }
}

fn render(line: &str) -> Screen {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, ROWS - 1, tx);
    vt.advance(line.as_bytes());

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &[], None, COLS, ROWS, false, None)
        .expect("render");

    let mut screen = Screen::new();
    screen.feed(&String::from_utf8_lossy(&out));
    screen
}

#[test]
fn wide_glyph_does_not_shift_the_rest_of_the_line() {
    let screen = render("A日B\r\n");
    let text = screen.line(FIRST_TERM_ROW);
    assert!(
        text.starts_with("A日B"),
        "expected the text at the start of the row, got {text:?}"
    );
}

#[test]
fn two_wide_glyphs_do_not_accumulate_drift() {
    let screen = render("x🙂y日z\r\n");
    let text = screen.line(FIRST_TERM_ROW);
    assert!(
        text.starts_with("x🙂y日z"),
        "expected no drift after two wide glyphs, got {text:?}"
    );
}

/// A wide glyph at the end of the row must not wrap the line below.
#[test]
fn wide_glyph_near_the_edge_does_not_wrap() {
    let screen = render("abcdefghijklmnopqr日\r\n");
    let row = screen.line(FIRST_TERM_ROW);
    let next = screen.line(FIRST_TERM_ROW + 1);
    assert!(
        next.trim().is_empty(),
        "the row below must stay empty, got {next:?} (row was {row:?})"
    );
}

/// Programs erase by writing spaces. Skipping those cells left the previous
/// glyphs on screen, which looked like duplicated or interleaved text.
#[test]
fn erasing_with_spaces_removes_the_old_glyphs() {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, ROWS - 1, tx);
    vt.advance(b"ABCD");

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::new();

    let mut first = Vec::new();
    renderer
        .render_frame(&mut first, &vt, &[], None, COLS, ROWS, false, None)
        .expect("first render");
    screen.feed(&String::from_utf8_lossy(&first));
    assert!(
        screen.line(FIRST_TERM_ROW).starts_with("ABCD"),
        "first frame should show the text, got {:?}",
        screen.line(FIRST_TERM_ROW)
    );

    // Same row, but the two middle cells are now spaces.
    vt.advance(b"\rA  D");

    let mut second = Vec::new();
    renderer
        .render_frame(&mut second, &vt, &[], None, COLS, ROWS, false, None)
        .expect("second render");
    screen.feed(&String::from_utf8_lossy(&second));

    let line = screen.line(FIRST_TERM_ROW);
    assert!(
        line.starts_with("A  D"),
        "erasing with spaces must clear the old glyphs, got {line:?}"
    );
}
