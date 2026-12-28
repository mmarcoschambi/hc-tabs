//! Answering a blocked agent from the tab bar.
//!
//! The bar has to answer one question without the user leaving the tab they are
//! reading: press Enter in the *other* tab, and make sure the key lands where the
//! button was drawn. The layout is right-aligned on purpose — a button that moves
//! with the tab strip is a button the user has to look for — so these tests pin
//! the edge, the cut, and the draw/hit-test agreement.

use std::sync::mpsc::channel;

use hc_tabs::approve;
use hc_tabs::protocol::types::Terminal;
use hc_tabs::render::{Renderer, TabBarPosition, TabItem};
use hc_tabs::tabstrip;
use hc_tabs::vt::VtEmulator;

fn term(address: &str, name: &str, state: Option<(&str, Option<&str>)>) -> Terminal {
    let mut value = serde_json::json!({
        "address": address,
        "name": name,
        "title": "",
        "state": "live",
        "labels": {},
    });
    if let Some((status_state, msg)) = state {
        value["status"] = serde_json::json!({ "state": status_state, "msg": msg });
    }
    serde_json::from_value(value).expect("valid terminal json")
}

fn blocked(address: &str, name: &str, msg: &str) -> Terminal {
    term(address, name, Some(("blocked", Some(msg))))
}

#[test]
fn the_button_never_moves_from_the_right_edge() {
    for cols in [60_usize, 80, 151] {
        let hint = approve::layout(20, cols, "t2: allow the push?").expect("a hint fits");
        assert_eq!(
            hint.button_start + approve::BUTTON_WIDTH,
            cols,
            "the button ends exactly at the right edge of a {cols}-column bar"
        );
        assert_eq!(
            hint.first_col + hint.text.chars().count(),
            hint.button_start,
            "the question ends where the button starts"
        );
    }
}

#[test]
fn the_button_label_width_matches_the_columns_it_reserves() {
    assert_eq!(approve::BUTTON_LABEL.chars().count(), approve::BUTTON_WIDTH);
}

#[test]
fn a_bar_with_no_room_shows_no_hint() {
    // The button is 9 columns; with the question and its markers there is
    // nothing left to read, so the bar stays clean instead of showing "?".
    assert!(approve::layout(0, approve::BUTTON_WIDTH + 4, "allow the push?").is_none());
    assert!(approve::layout(120, 120, "allow the push?").is_none());
}

#[test]
fn a_long_question_is_cut_and_never_reaches_the_button() {
    let long = "t2: ".to_string() + &"allow the guarded push to main ".repeat(20);
    let hint = approve::layout(20, 100, &long).expect("a hint fits");

    assert!(
        hint.text.trim_end().ends_with('…'),
        "the cut is marked: {:?}",
        hint.text
    );
    assert!(
        hint.first_col + hint.text.chars().count() <= hint.button_start,
        "the question cannot run under the button"
    );
    assert!(hint.first_col >= 20, "the hint cannot cover the tabs");
}

#[test]
fn only_the_button_answers_a_click() {
    let hint = approve::layout(20, 120, "t2: allow the push?").expect("a hint fits");

    assert!(hint.is_button_click(hint.button_start));
    assert!(hint.is_button_click(hint.button_start + approve::BUTTON_WIDTH - 1));
    assert!(
        !hint.is_button_click(hint.button_start - 1),
        "the question is not a button"
    );
    assert!(
        !hint.is_button_click(hint.button_start + approve::BUTTON_WIDTH),
        "the column after the button is not the button"
    );
}

#[test]
fn the_hint_repeats_what_the_agent_asked() {
    let waiting = blocked(
        "t62",
        "hc-tabs-w",
        "**Allow guarded git push?**\n\n``git push`` sets off CI",
    );

    assert_eq!(
        approve::question(&waiting),
        "hc-tabs-w: Allow guarded git push?",
        "one line, no markdown, and the tab it belongs to"
    );
}

#[test]
fn a_tab_without_a_message_still_names_itself() {
    let waiting = term("t62", "hc-tabs-w", Some(("blocked", None)));
    assert_eq!(approve::question(&waiting), "hc-tabs-w");
}

#[test]
fn a_tab_that_is_not_blocked_is_not_waiting_for_an_answer() {
    assert!(!approve::is_blocked(&term("t1", "shell", None)));
    assert!(!approve::is_blocked(&term("t1", "shell", Some(("working", None)))));
    assert!(!approve::is_blocked(&term("t1", "shell", Some(("done", None)))));
    assert!(approve::is_blocked(&blocked("t1", "shell", "sure?")));
}

#[test]
fn the_oldest_blocked_tab_is_the_one_the_button_answers() {
    let terminals = vec![
        term("t1", "work", Some(("working", None))),
        blocked("t2", "second", "sure?"),
        blocked("t3", "third", "and this one?"),
    ];

    let (idx, hint) = approve::hint(&terminals, 20, 120).expect("a hint fits");
    assert_eq!(idx, 1, "the tab waiting longest is answered first");
    assert!(hint.text.contains("second"), "and the hint says which");
}

#[test]
fn a_strip_of_working_tabs_shows_no_button() {
    let terminals = vec![
        term("t1", "work", Some(("working", None))),
        term("t2", "shell", Some(("done", None))),
    ];

    assert!(approve::hint(&terminals, 20, 120).is_none());
}

#[test]
fn approving_presses_enter_and_types_nothing_else() {
    let (method, params) = approve::approve_call("t62");

    assert_eq!(method, "terminal.keys");
    assert_eq!(params["terminal"], "t62");
    assert_eq!(
        params["keys"],
        serde_json::json!(["enter"]),
        "Enter confirms the highlighted answer; nothing is pasted into the dialog"
    );
}

/// Walk the emitted escape stream and keep only the characters a terminal would
/// print on the tab-bar row.
fn printed(bytes: &[u8]) -> String {
    let mut text: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut chars = bytes.iter().copied().peekable();
    while let Some(byte) = chars.next() {
        if byte == 0x1b {
            // CSI: skip to the final byte of the sequence.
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

#[test]
fn the_bar_draws_the_button_in_the_columns_it_hit_tests() {
    const COLS: u16 = 120;
    let terminals = vec![
        term("t1", "work", Some(("working", None))),
        blocked("t2", "hc-tabs-w", "Allow guarded git push?"),
    ];
    let alerts = std::collections::HashMap::new();

    let (tx, rx) = channel();
    std::mem::forget(rx);
    let vt = VtEmulator::new("pane", COLS, 4, tx);
    let tabs: Vec<TabItem<'_>> = terminals
        .iter()
        .enumerate()
        .map(|(idx, terminal)| TabItem {
            terminal,
            unread_alert: false,
            is_active: idx == 0,
        })
        .collect();

    let mut renderer = Renderer::new(TabBarPosition::Top);
    let mut out: Vec<u8> = Vec::new();
    renderer
        .render_frame(&mut out, &vt, &tabs, None, COLS, 4, false, None)
        .expect("render_frame");

    // The row is cleared with `2K` and then painted left to right, so everything
    // up to the end of the button label is one continuous run of columns.
    let clear = b"\x1b[2K\x1b[0m";
    let from = out
        .windows(clear.len())
        .position(|window| window == clear)
        .expect("the tab bar starts by clearing its row")
        + clear.len();
    let to = out
        .windows(approve::BUTTON_LABEL.len())
        .position(|window| window == approve::BUTTON_LABEL.as_bytes())
        .expect("the blocked tab draws the approve button")
        + approve::BUTTON_LABEL.len();

    let bar = printed(&out[from..to]);
    assert_eq!(
        bar.chars().count(),
        COLS as usize,
        "the button ends exactly at the right edge: {bar:?}"
    );
    assert!(bar.contains("Allow guarded git push?"), "the question is shown: {bar:?}");

    // And the click lands there: same terminals, same start column, from the
    // strip the renderer would have drawn.
    let widths = tabstrip::tab_widths(&terminals, 0, &alerts, 0);
    let strip = tabstrip::StripFrame::new(
        &widths,
        tabstrip::layout(&widths, 0, COLS as usize - tabstrip::NEW_TAB_WIDTH),
    );
    let start = strip.total_col() + tabstrip::NEW_TAB_WIDTH;
    let (idx, hint) = approve::hint(&terminals, start, COLS as usize).expect("a hint fits");
    assert_eq!(idx, 1);
    assert!(
        hint.is_button_click(hint.button_start + approve::BUTTON_WIDTH - 1),
        "the last drawn column is on the button"
    );
}
