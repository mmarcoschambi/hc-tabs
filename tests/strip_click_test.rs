//! What the bar draws is what the pointer hits, and it is never wider than the bar.
//!
//! A verifier proved these could disagree. The renderer gives up columns for the
//! create card and for its own notice before it lays the cards out; the click test
//! only knew `cols`. Every case below was reproduced outside this repository with
//! the real renderer and the real hit test: a click on a card the bar had slid
//! selected the tab to its left, the `+` button answered with a tab that was never
//! drawn, the approve button was dead, and a second round showed a cut card drawing
//! more columns than the layout had given it, so the row ran past the bar and
//! wrapped.
//!
//! So the rules pinned here are the ones the bugs broke: the row fits in the bar,
//! the `+` starts exactly where the layout says, and every drawn card is the card
//! under those columns.

use std::sync::mpsc;

use hc_tabs::mouse::{self, TabBarHit};
use hc_tabs::protocol::types::Terminal;
use hc_tabs::render::{EditorView, Renderer, TabBarPosition, TabItem};
use hc_tabs::vt::VtEmulator;
use hc_tabs::width::display_width;

const ROWS: u16 = 24;

fn emulator(cols: u16) -> VtEmulator {
    let (tx, rx) = mpsc::channel();
    // Keep the receiving end alive: the emulator pushes events into it.
    std::mem::forget(rx);
    VtEmulator::new("pane", cols, ROWS, tx)
}

fn live(address: &str, name: &str) -> Terminal {
    serde_json::from_value(serde_json::json!({
        "address": address,
        "name": name,
        "title": "",
        "state": "live",
        "labels": {},
    }))
    .expect("terminal json")
}

fn blocked(address: &str, name: &str, msg: &str) -> Terminal {
    serde_json::from_value(serde_json::json!({
        "address": address,
        "name": name,
        "title": "",
        "state": "live",
        "labels": {},
        "status": { "state": "blocked", "msg": msg },
    }))
    .expect("terminal json")
}

fn terminals(count: usize) -> Vec<Terminal> {
    (0..count)
        .map(|idx| live(&format!("t{idx}"), &format!("tab-{idx}")))
        .collect()
}

/// The bytes the renderer wrote, with the escape sequences taken out.
fn printed(bytes: &[u8]) -> String {
    let mut text: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut chars = bytes.iter().copied().peekable();
    while let Some(byte) = chars.next() {
        if byte == 0x1b {
            if chars.peek() == Some(&b'[') {
                chars.next();
                for next in chars.by_ref() {
                    if (0x40..=0x7e).contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        text.push(byte);
    }
    String::from_utf8_lossy(&text).into_owned()
}

/// The bar row alone: the frame writes it first, and the viewport starts at row 2.
fn bar_row(out: &[u8]) -> String {
    let start = out
        .windows(7)
        .position(|window| window == b"\x1b[1;1H")
        .map(|at| at + 7)
        .unwrap_or(0);
    let end = out[start..]
        .windows(6)
        .position(|window| window == b"\x1b[2;1H")
        .map(|at| start + at)
        .unwrap_or(out.len());
    printed(&out[start..end])
}

/// Render the bar on `cols` columns and hand back the visible row and the strip
/// the renderer laid out.
fn bar(
    terminals: &[Terminal],
    active: usize,
    notice: Option<&str>,
    cols: u16,
    editor: Option<EditorView<'_>>,
) -> (String, Renderer) {
    let vt = emulator(cols);
    let tabs: Vec<TabItem> = terminals
        .iter()
        .enumerate()
        .map(|(idx, terminal)| TabItem {
            terminal,
            unread_alert: false,
            is_active: idx == active,
        })
        .collect();
    let mut renderer = Renderer::new(TabBarPosition::Top);
    renderer.set_notice(notice);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &tabs, None, cols, ROWS, false, editor)
        .expect("render_frame");
    (bar_row(&out), renderer)
}

/// The column where `name` was drawn, if it was drawn at all.
fn column_of(row: &str, name: &str) -> Option<usize> {
    row.find(name).map(|byte| display_width(&row[..byte]))
}

/// Every card the row shows answers with its own tab, notice or not.
#[test]
fn a_card_is_hit_where_the_bar_drew_it() {
    let terminals = terminals(8);
    for notice in [None, Some("the core refused a new tab: name_taken")] {
        let (row, renderer) = bar(&terminals, 0, notice, 80, None);
        let strip = renderer.strip();
        let mut drawn = 0;
        for (idx, term) in terminals.iter().enumerate() {
            let Some(col) = column_of(&row, term.display_name()) else {
                continue;
            };
            drawn += 1;
            assert_eq!(
                mouse::tab_bar_hit(col, &terminals, &strip, 80),
                TabBarHit::Tab(idx),
                "the card drawn at column {col} is tab {idx}, notice {notice:?}: {row:?}"
            );
        }
        assert!(drawn > 0, "the bar drew something: {row:?}");
    }
}

/// The `+` button is drawn where it is clicked, even when the strip is full and
/// the notice is taking its slice.
#[test]
fn the_new_tab_button_is_hit_where_the_bar_drew_it() {
    let terminals = terminals(8);
    for notice in [None, Some("the core refused a new tab: name_taken")] {
        let (row, renderer) = bar(&terminals, 0, notice, 80, None);
        let strip = renderer.strip();
        let col = column_of(&row, " + ").expect("the button is drawn");
        assert_eq!(
            mouse::tab_bar_hit(col, &terminals, &strip, 80),
            TabBarHit::NewTab,
            "the button at column {col}, notice {notice:?}: {row:?}"
        );
        assert_eq!(
            mouse::tab_bar_hit(col + 1, &terminals, &strip, 80),
            TabBarHit::NewTab,
            "the middle of the button at column {col}, notice {notice:?}: {row:?}"
        );
    }
}

/// A strip that slid to keep the active tab in view: the cards are somewhere else
/// on the row, and the clicks have to follow them.
#[test]
fn a_slid_strip_is_clicked_where_it_was_drawn() {
    let terminals = terminals(12);
    for notice in [None, Some("the core refused a new tab: name_taken")] {
        let (row, renderer) = bar(&terminals, 11, notice, 80, None);
        let strip = renderer.strip();
        assert!(strip.first() > 0, "the strip slid: {row:?}");

        let mut drawn = 0;
        for idx in strip.first()..strip.end() {
            let name = terminals[idx].display_name();
            let Some(col) = column_of(&row, name) else {
                continue;
            };
            drawn += 1;
            assert_eq!(
                mouse::tab_bar_hit(col, &terminals, &strip, 80),
                TabBarHit::Tab(idx),
                "the slid card {name} at column {col}, notice {notice:?}: {row:?}"
            );
        }
        assert!(drawn > 0, "the slid strip drew a card: {row:?}");
    }
}

/// The approve button answers where it is drawn, and a notice on the bar does not
/// make it dead: an agent waits on that click.
#[test]
fn the_approve_button_is_hit_where_the_bar_drew_it() {
    let mut terminals: Vec<Terminal> = (0..3)
        .map(|idx| live(&format!("t{idx}"), &format!("tab-{idx}")))
        .collect();
    terminals.push(blocked("tb", "guarded", "Allow guarded git push?"));

    for notice in [None, Some("the core refused a new tab: name_taken")] {
        let (row, renderer) = bar(&terminals, 0, notice, 80, None);
        let strip = renderer.strip();
        let col = column_of(&row, hc_tabs::approve::BUTTON_LABEL).expect("the button is drawn");

        let answered = (0..hc_tabs::approve::BUTTON_WIDTH).any(|offset| {
            mouse::tab_bar_hit(col + offset, &terminals, &strip, 80) == TabBarHit::Approve(3)
        });
        assert!(
            answered,
            "the approve button drawn at column {col} answers, notice {notice:?}: {row:?}"
        );
    }
}

/// One tab wider than the whole bar is drawn cut; the click test must stop where
/// the cut stops, or the `+` button's columns answer with that tab.
#[test]
fn a_card_cut_short_does_not_own_the_button() {
    let terminals = vec![live("t1", &"x".repeat(100))];

    for notice in [None, Some("the core refused a new tab: name_taken")] {
        let (row, renderer) = bar(&terminals, 0, notice, 80, None);
        let strip = renderer.strip();
        let col = column_of(&row, " + ").expect("the button is drawn");

        assert_eq!(
            mouse::tab_bar_hit(col, &terminals, &strip, 80),
            TabBarHit::NewTab,
            "the cut card leaves the button alone: {row:?}"
        );
    }
}

/// A verifier's second round: when the layout cut a card below its own furniture,
/// the renderer still wrote six columns for it, so the row ran past the bar and
/// wrapped — and the notice was clipped against the layout, not the screen.
#[test]
fn the_bar_never_draws_past_its_own_width() {
    let terminals = terminals(8);
    let long_notice = "the core refused a new tab: that name is taken by another live tab";
    let mut over: Vec<(u16, usize)> = Vec::new();

    for cols in 10..=90u16 {
        for notice in [None, Some(long_notice)] {
            let (row, _) = bar(&terminals, 0, notice, cols, None);
            let width = display_width(&row);
            if width > cols as usize {
                over.push((cols, width));
            }
        }
    }

    assert!(
        over.is_empty(),
        "the row drew past the bar (cols, drawn): {over:?}"
    );
}

/// The same rule while the create card is open: its columns are reserved, and
/// what is left is often narrower than a card's own furniture.
#[test]
fn the_bar_with_the_create_card_never_draws_past_its_own_width() {
    let terminals = terminals(8);
    let buffer = "a-name-that-goes-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on";
    let mut over: Vec<(u16, usize)> = Vec::new();

    for cols in 40..=90u16 {
        let (row, _) = bar(
            &terminals,
            0,
            None,
            cols,
            Some(EditorView::Create {
                buffer,
                taken: false,
            }),
        );
        let width = display_width(&row);
        if width > cols as usize {
            over.push((cols, width));
        }
    }

    assert!(
        over.is_empty(),
        "the row drew past the bar (cols, drawn): {over:?}"
    );
}

/// Whatever the cards and the bar are, the `+` is drawn exactly where the layout
/// says it starts: everything after the last card is measured from there.
///
/// A verifier found this off by one whenever `truncate` refused to split a wide
/// glyph, and by six whenever the cut went below the card's own furniture.
#[test]
fn the_button_starts_exactly_where_the_layout_says() {
    let names: [&str; 3] = [
        "plain-name",
        "ab日本語日本語日本語日本語日本語日本語日本語日本語日本語日本語",
        &"x".repeat(100),
    ];
    let mut wrong: Vec<(u16, &str, usize, usize)> = Vec::new();

    for name in names {
        let terminals = vec![live("t1", name), live("t2", "second")];
        for cols in 12..=90u16 {
            let (row, renderer) = bar(&terminals, 0, None, cols, None);
            let strip = renderer.strip();
            let Some(col) = column_of(&row, " + ") else {
                continue;
            };
            if col != strip.total_col() {
                wrong.push((cols, name, col, strip.total_col()));
            }
        }
    }

    assert!(
        wrong.is_empty(),
        "the button is drawn left of the layout (cols, name, drawn, layout): {wrong:?}"
    );
}
