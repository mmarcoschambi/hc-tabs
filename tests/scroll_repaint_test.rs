//! Scrolling repaints the whole viewport.
//!
//! Rows that reach the last column skip the tail clear (`ESC [ K`), so after a
//! scroll any cell the new view leaves blank has to be erased some other way.
//! These tests replay two frames into a screen model and check that nothing from
//! the old view survives.
//!
//! A scroll also has to say what it wants for the leading columns, and say it in
//! the frame. An indented line leaves those cells blank, so a frame that asks the
//! terminal to erase them hands the decision to the layer that re-renders the
//! viewport from its own copy of the screen (ConPTY), and whatever cells that
//! layer skips keep the previous view's glyphs: the wheel-up ghost is an indented
//! row wearing the first columns of the un-indented row that used to sit there.
//! A scrolled frame therefore blanks every viewport row first — what a tab switch
//! does, and the only thing that put the view right — and writes the columns
//! before the text instead of erasing them.

use std::sync::mpsc::channel;

use hc_tabs::render::{Renderer, TabBarPosition};
use hc_tabs::sidebar::{FocusTarget, Sidebar};
use hc_tabs::vt::VtEmulator;

const COLS: u16 = 40;
const TERM_ROWS: u16 = 3;
const ROWS: u16 = TERM_ROWS + 1;
const FIRST_TERM_ROW: u16 = 2;

struct Screen {
    cells: Vec<char>,
    cols: u16,
    rows: u16,
    row: u16,
    col: u16,
}

impl Screen {
    fn new() -> Self {
        Self::with_size(COLS, ROWS)
    }

    fn with_size(cols: u16, rows: u16) -> Self {
        Self {
            cells: vec![' '; (cols * rows) as usize],
            cols,
            rows,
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
                        let start = ((self.row - 1) * self.cols + (self.col - 1)) as usize;
                        let end = ((self.row - 1) * self.cols + self.cols) as usize;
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
            let index = ((self.row - 1) * self.cols + (self.col - 1)) as usize;
            if self.row <= self.rows && index < self.cells.len() {
                self.cells[index] = ch;
            }
            self.col += 1;
            i += 1;
        }
    }

    fn line(&self, row: u16) -> String {
        let start = ((row - 1) * self.cols) as usize;
        self.cells[start..start + self.cols as usize].iter().collect()
    }
}

fn full_row(letter: char) -> String {
    std::iter::repeat_n(letter, COLS as usize).collect()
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
    vt.advance(" ".repeat(20).as_bytes());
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
    vt.advance(" ".repeat(27).as_bytes());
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

/// Six viewport rows, so the un-indented item that an indented line replaces is
/// three and six rows away — the distance the wheel-up ghost was seen at.
const VIEW_COLS: u16 = 40;
const VIEW_ROWS: u16 = 6;

/// A chat-like document: numbered items that fill the row, then the 8-space
/// indented continuation agy draws under them, alternating.
fn bulleted_document() -> Vec<String> {
    let mut doc = Vec::new();
    for i in 0..12 {
        let tag = format!("{:02}. ", 10 + i);
        doc.push(format!(
            "{tag}{}",
            "x".repeat(VIEW_COLS as usize - tag.len())
        ));
        doc.push(format!("        \u{2022} vineta {i}"));
    }
    doc
}

/// The document in a pane, with no newline after its last line: a trailing one
/// scrolls the grid by a row and moves every line the fixture expects to see.
fn chat_pane() -> VtEmulator {
    let (tx, _rx) = channel();
    let mut vt = VtEmulator::new("pane", VIEW_COLS, VIEW_ROWS, tx);
    let doc = bulleted_document();
    for (index, line) in doc.iter().enumerate() {
        vt.advance(line.as_bytes());
        if index + 1 < doc.len() {
            vt.advance(b"\r\n");
        }
    }
    vt
}

/// The first `cols` columns of a screen row: the panel that sits beside the pane.
fn panel_row(screen: &Screen, row: u16, cols: u16) -> String {
    screen.line(row).chars().take(cols as usize).collect()
}

fn painted(vt: &VtEmulator) -> Vec<String> {
    let offset = vt.display_offset() as i32;
    let content = vt.term.renderable_content();
    let mut text: Vec<Vec<char>> = vec![vec![' '; VIEW_COLS as usize]; VIEW_ROWS as usize];
    for cell in content.display_iter {
        let line = cell.point.line.0 + offset;
        if !(0..VIEW_ROWS as i32).contains(&line) {
            continue;
        }
        let col = cell.point.column.0;
        if col < VIEW_COLS as usize {
            text[line as usize][col] = cell.c;
        }
    }
    text.into_iter()
        .map(|row| row.into_iter().collect())
        .collect()
}

fn render(renderer: &mut Renderer, vt: &VtEmulator, screen: &mut Screen) -> String {
    let mut frame = Vec::new();
    renderer
        .render_frame(
            &mut frame,
            vt,
            &[],
            None,
            VIEW_COLS,
            VIEW_ROWS + 1,
            false,
            None,
        )
        .unwrap();
    let text = String::from_utf8_lossy(&frame).to_string();
    screen.feed(&text);
    text
}

/// What the frame spends on one viewport row the last time it paints it: from
/// its absolute move to the next row's. The frame blanks its rows first, so the
/// last move is the one that carries the row's content.
fn row_segment(frame: &str, row: u16, col: u16) -> String {
    let start = format!("\u{1b}[{row};{col}H");
    let Some(at) = frame.rfind(&start) else {
        return String::new();
    };
    let rest = &frame[at + start.len()..];
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && !bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'H' && rest[i..j].ends_with(";1") {
                return rest[..i].to_string();
            }
            i = j;
        }
        i += 1;
    }
    rest.to_string()
}

/// The characters a segment prints, with every escape removed: what the row
/// actually writes, as opposed to what it asks the terminal to erase.
fn printed(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && !bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        let ch = segment[i..].chars().next().expect("a boundary character");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[test]
fn three_line_scrolls_put_indented_rows_where_full_ones_were() {
    let mut vt = chat_pane();

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::with_size(VIEW_COLS, VIEW_ROWS + 1);
    render(&mut renderer, &vt, &mut screen);

    let mut flips = 0;
    for step in 1..=4 {
        let before: Vec<String> = (0..VIEW_ROWS)
            .map(|i| screen.line(FIRST_TERM_ROW + i))
            .collect();

        vt.scroll_up(3);
        render(&mut renderer, &vt, &mut screen);

        let want = painted(&vt);
        for (index, expected) in want.iter().enumerate() {
            let row = FIRST_TERM_ROW + index as u16;
            let got = screen.line(row);
            assert_eq!(
                got.trim_end(),
                expected.trim_end(),
                "step {step} row {row} did not follow the grid"
            );
            // The old view is the frame before, at the same screen row: nothing
            // of it may survive a scroll.
            if before[index].trim_end() != expected.trim_end() {
                assert_eq!(
                    got,
                    expected.as_str(),
                    "step {step} row {row} kept columns of the row it replaced"
                );
            }
            if !before[index].starts_with(' ') && expected.starts_with("        ") {
                flips += 1;
            }
        }
    }

    assert!(
        flips >= 3,
        "the fixture must replace full-width rows with indented ones: {flips} flips"
    );
}

#[test]
fn a_scrolled_frame_blanks_every_viewport_row_first() {
    let mut vt = chat_pane();

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::with_size(VIEW_COLS, VIEW_ROWS + 1);
    render(&mut renderer, &vt, &mut screen);

    // The view moves: the frame that paints it has to blank the rows it is about
    // to repaint, or a terminal that keeps its own idea of the screen (ConPTY)
    // can leave the cells it considers unchanged showing the old view.
    vt.scroll_up(3);
    let frame = render(&mut renderer, &vt, &mut screen);
    for row in FIRST_TERM_ROW..FIRST_TERM_ROW + VIEW_ROWS {
        let blank = format!("\u{1b}[{row};1H\u{1b}[0m\u{1b}[K");
        assert!(
            frame.contains(&blank),
            "row {row} was not blanked before it was repainted: {frame:?}"
        );
    }
}

#[test]
fn an_indented_row_writes_the_columns_before_its_text() {
    let mut vt = chat_pane();

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::with_size(VIEW_COLS, VIEW_ROWS + 1);
    render(&mut renderer, &vt, &mut screen);

    // Three lines up, the top row of the view becomes an indented line where a
    // full-width one used to be.
    vt.scroll_up(3);
    let frame = render(&mut renderer, &vt, &mut screen);

    let segment = row_segment(&frame, FIRST_TERM_ROW, 1);
    assert!(
        printed(&segment).starts_with("        "),
        "the leading columns are left to the terminal: {segment:?}"
    );
    let text_at = segment.find('\u{2022}').expect("the row draws a bullet");
    assert!(
        !segment[..text_at].contains("\u{1b}[K"),
        "the span before the text is erased instead of written: {segment:?}"
    );
}

/// The same guarantee with the sidebar open: the pane starts to the right of it,
/// so the leading columns of a row belong to the pane. Writing them must blank
/// what the previous view left there without reaching into the sidebar columns.
#[test]
fn a_scrolled_row_indents_inside_the_pane_with_the_sidebar_open() {
    let mut sidebar = Sidebar::new(std::env::temp_dir());
    sidebar.open = true;
    sidebar.width = 15;
    sidebar.focus = FocusTarget::Terminal;

    let sidebar_w = sidebar.effective_width(VIEW_COLS);
    let pane_col = sidebar_w + 2; // 1-based first column of the pane
    let pane_cols = VIEW_COLS - sidebar_w - 1;

    // Rows that fill the pane, then the indented rows agy draws under them.
    let mut vt = VtEmulator::new("pane", VIEW_COLS, VIEW_ROWS, channel().0);
    let doc: Vec<String> = (0..12)
        .flat_map(|i| {
            let tag = format!("{i:02}. ");
            [
                format!("{tag}{}", "x".repeat(pane_cols as usize - tag.len())),
                format!("        \u{2022} vineta {i}"),
            ]
        })
        .collect();
    for (index, line) in doc.iter().enumerate() {
        vt.advance(line.as_bytes());
        if index + 1 < doc.len() {
            vt.advance(b"\r\n");
        }
    }

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut screen = Screen::with_size(VIEW_COLS, VIEW_ROWS + 1);
    let mut frame = Vec::new();
    renderer
        .render_frame(
            &mut frame,
            &vt,
            &[],
            Some(&sidebar),
            VIEW_COLS,
            VIEW_ROWS + 1,
            false,
            None,
        )
        .unwrap();
    screen.feed(&String::from_utf8_lossy(&frame));

    let sidebar_was: Vec<String> = (0..VIEW_ROWS)
        .map(|i| panel_row(&screen, FIRST_TERM_ROW + i, sidebar_w))
        .collect();

    vt.scroll_up(3);
    let mut frame = Vec::new();
    renderer
        .render_frame(
            &mut frame,
            &vt,
            &[],
            Some(&sidebar),
            VIEW_COLS,
            VIEW_ROWS + 1,
            false,
            None,
        )
        .unwrap();
    let text = String::from_utf8_lossy(&frame).to_string();
    screen.feed(&text);

    // The row that became an indented line writes the pane's own leading columns.
    let row = FIRST_TERM_ROW;
    let segment = row_segment(&text, row, pane_col);
    assert!(
        printed(&segment).starts_with("        "),
        "the pane's leading columns are left to the terminal: {segment:?}"
    );

    // Nothing of the full-width row that lived on that line may survive it.
    let after = screen.line(row);
    let lead: String = after.chars().skip(pane_col as usize - 1).take(8).collect();
    assert_eq!(
        lead, "        ",
        "the old row's columns survived inside the pane: {after:?}"
    );
    assert_eq!(
        after.chars().nth(pane_col as usize - 1 + 8),
        Some('\u{2022}'),
        "the indent does not start at the pane: {after:?}"
    );

    // And the pane never writes over the panel beside it.
    for (index, was) in sidebar_was.iter().enumerate() {
        let row = FIRST_TERM_ROW + index as u16;
        assert_eq!(
            &panel_row(&screen, row, sidebar_w),
            was,
            "row {row} wrote into the sidebar columns"
        );
    }
}
