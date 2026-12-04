//! Scrolling repaints the whole viewport.
//!
//! Rows that reach the last column skip the tail clear (`ESC [ K`), so after a
//! scroll any cell the new view leaves blank has to be erased some other way.
//! These tests replay two frames into a screen model and check that nothing from
//! the old view survives.

use std::sync::mpsc::channel;

use hc_tabs::render::{Renderer, TabBarPosition};
use hc_tabs::vt::VtEmulator;

const COLS: u16 = 40;
const TERM_ROWS: u16 = 3;
const ROWS: u16 = TERM_ROWS + 1;
const FIRST_TERM_ROW: u16 = 2;

struct Screen {
    cells: Vec<char>,
    row: u16,
    col: u16,
}

impl Screen {
    fn new() -> Self {
        Self {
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
                match chars[j] {
                    'H' => {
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
                    // Erase to end of line.
                    'K' => {
                        let start = ((self.row - 1) * COLS + (self.col - 1)) as usize;
                        let end = ((self.row - 1) * COLS + COLS) as usize;
                        for cell in self.cells.iter_mut().take(end).skip(start) {
                            *cell = ' ';
                        }
                    }
                    _ => {}
                }
                i = j + 1;
                continue;
            }
            let ch = chars[i];
            let index = ((self.row - 1) * COLS + (self.col - 1)) as usize;
            if index < self.cells.len() {
                self.cells[index] = ch;
            }
            self.col += 1;
            i += 1;
        }
    }

    fn line(&self, row: u16) -> String {
        let start = ((row - 1) * COLS) as usize;
        self.cells[start..start + COLS as usize].iter().collect()
    }
}

fn full_row(letter: char) -> String {
    std::iter::repeat(letter).take(COLS as usize).collect()
}

#[test]
fn scrolling_replaces_the_whole_view_without_leftovers() {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, TERM_ROWS, tx);

    // Twelve full-width rows, one distinct letter per row, so any surviving
    // cell from the previous view is obvious.
    let letters = [
        'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L',
    ];
    for letter in letters {
        vt.advance(full_row(letter).as_bytes());
        vt.advance(b"\r\n");
    }

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::new();

    let mut first = Vec::new();
    renderer
        .render_frame(&mut first, &vt, &[], None, COLS, ROWS, false, None)
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&first));


    vt.scroll_up(3);
    assert_eq!(vt.display_offset(), 3);

    let mut second = Vec::new();
    renderer
        .render_frame(&mut second, &vt, &[], None, COLS, ROWS, false, None)
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&second));

    // The grid is the source of truth: whatever letter heads each visible row,
    // the screen must show that row and nothing from the previous view.
    let mut expected: Vec<char> = Vec::new();
    for cell in vt.term.renderable_content().display_iter {
        let screen_line = cell.point.line.0 + vt.display_offset() as i32;
        if cell.point.column.0 == 0 && (0..TERM_ROWS as i32).contains(&screen_line) {
            expected.push(cell.c);
        }
    }
    assert_eq!(expected.len(), TERM_ROWS as usize, "expected one head per row");

    for (offset, head) in expected.iter().enumerate() {
        let row = FIRST_TERM_ROW + offset as u16;
        let line = screen.line(row);
        assert!(
            line.starts_with(&head.to_string()),
            "row {row} should start with {head}, got {line:?}"
        );
        let distinct: Vec<char> = {
            let mut set: Vec<char> = line.chars().filter(|c| *c != ' ').collect();
            set.sort_unstable();
            set.dedup();
            set
        };
        assert_eq!(
            distinct.len(),
            1,
            "row {row} mixes characters from the old and new view: {line:?}"
        );
    }
}

/// A row with content on both sides of a wide blank span (Pi's two-column
/// layout: chat on the left, Status/Todos panels on the right). The renderer
/// jumps over the blank span with an absolute move, so anything a previous
/// frame left there survived.
#[test]
fn wide_blank_span_in_the_middle_of_a_row_is_erased() {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, TERM_ROWS, tx);

    // Left text, a long blank run, then a right-hand panel.
    vt.advance(b"LEFTTEXT");
    vt.advance(std::iter::repeat(' ').take(20).collect::<String>().as_bytes());
    vt.advance(b"RIGHT");

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::new();
    let mut first = Vec::new();
    renderer
        .render_frame(&mut first, &vt, &[], None, COLS, ROWS, false, None)
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&first));
    assert!(screen.line(FIRST_TERM_ROW).starts_with("LEFTTEXT"));

    // Same row, same right panel, but the left text is now a single character.
    vt.advance(b"[1;1HY");
    vt.advance(std::iter::repeat(' ').take(27).collect::<String>().as_bytes());
    vt.advance(b"RIGHT");

    let mut second = Vec::new();
    renderer
        .render_frame(&mut second, &vt, &[], None, COLS, ROWS, false, None)
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&second));

    let line = screen.line(FIRST_TERM_ROW);
    assert!(
        !line.contains("LEFTTEXT"),
        "old text under the blank span survived: {line:?}"
    );
    assert!(line.starts_with("Y "), "left column should be Y: {line:?}");
    assert!(
        line.trim_end().ends_with("RIGHT"),
        "right panel must still be drawn: {line:?}"
    );
}

/// A frame with no content at all must wipe the previous one. This is the
/// `Ctrl+A l` path in miniature: repainting an empty grid has to erase the
/// screen, not leave the old text behind.
#[test]
fn a_frame_with_no_content_clears_the_previous_one() {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", COLS, TERM_ROWS, tx);
    vt.advance(full_row('Z').as_bytes());

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::new();
    let mut first = Vec::new();
    renderer
        .render_frame(&mut first, &vt, &[], None, COLS, ROWS, false, None)
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&first));
    assert!(screen.line(FIRST_TERM_ROW).starts_with("ZZZZ"));

    // Blank the whole row by writing spaces over it.
    vt.advance(b"[1;1H");
    for _ in 0..COLS {
        vt.advance(b" ");
    }

    let mut second = Vec::new();
    renderer
        .render_frame(&mut second, &vt, &[], None, COLS, ROWS, false, None)
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&second));

    let line = screen.line(FIRST_TERM_ROW);
    assert!(
        line.trim().is_empty(),
        "an empty frame must clear the row, got {line:?}"
    );
}
