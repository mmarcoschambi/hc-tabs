//! The tab strip: which card a click lands on, what a rename stores, and the
//! order a drag has to survive a restart with.
//!
//! Reported defects: the bottom tab bar could not be clicked at all (the hit test
//! hardcoded row 0 and `TabBarPosition::Top`), and there was no way to rename or
//! reorder a tab even though `herdr.tab` and a label could carry both. Later: with
//! more tabs than the window is wide the newer ones were never drawn and nothing
//! said so, and a click could land on a card the bar had not drawn.

use std::collections::HashMap;

use hc_tabs::protocol::types::Terminal;
use hc_tabs::render::TabBarPosition;
use hc_tabs::tabstrip::{
    apply_labels, fit, layout, marker_width, move_tab, name_holder, name_is_taken,
    order_writes, single_label, sort_by_order, tab_bar_row, tab_index_for, tab_widths,
    write_left_marker, write_right_marker, StripFrame, NAME_LABEL, NEW_TAB_BUTTON_WIDTH,
    ORDER_LABEL,
};
use hc_tabs::width::display_width;

fn term(address: &str, labels: &[(&str, &str)]) -> Terminal {
    let mut value = serde_json::json!({
        "address": address,
        "name": format!("shell-{address}"),
        "title": "",
        "state": "live",
        "labels": {},
    });
    for (key, val) in labels {
        value["labels"][key] = serde_json::json!(val);
    }
    serde_json::from_value(value).expect("valid terminal json")
}

fn no_alerts() -> HashMap<String, bool> {
    HashMap::new()
}

/// The columns each tab of `terminals` costs, the way the bar measures them.
fn widths(terminals: &[Terminal], active: usize, alerts: &HashMap<String, bool>) -> Vec<usize> {
    tab_widths(terminals, active, alerts, 0)
}

/// `count` tabs with short names, so a bar of a known width overflows on purpose.
fn many(count: usize) -> Vec<Terminal> {
    (0..count)
        .map(|idx| term(&format!("t{idx}"), &[]))
        .collect()
}

/// The strip a renderer with `budget` columns for the tabs would draw.
fn frame_of(widths: &[usize], active: usize, budget: usize) -> StripFrame<'_> {
    StripFrame::new(widths, layout(widths, active, budget))
}

/// The marker text, written the way the bar writes it.
fn marker(write: fn(&mut Vec<u8>, usize) -> std::io::Result<()>, hidden: usize) -> String {
    let mut out: Vec<u8> = Vec::new();
    write(&mut out, hidden).expect("a marker fits in memory");
    String::from_utf8(out).expect("the marker is utf-8")
}

#[test]
fn a_click_on_the_first_card_selects_the_first_tab() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let costs = widths(&terminals, 0, &no_alerts());
    let strip = frame_of(&costs, 0, 200);

    assert_eq!(strip.hit(0), Some(0));
    assert_eq!(strip.hit(4), Some(0));
}

#[test]
fn a_click_past_the_first_gap_selects_the_second_tab() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let costs = widths(&terminals, 0, &no_alerts());
    let strip = frame_of(&costs, 0, 200);
    let end = costs[0] + 1;

    // The last column before `end` is the one-column gap between the cards.
    assert_eq!(strip.hit(end - 1), None);
    assert_eq!(strip.hit(end), Some(1));
}

#[test]
fn a_click_after_the_last_card_is_not_a_tab() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let costs = widths(&terminals, 1, &no_alerts());
    let strip = frame_of(&costs, 1, 200);
    let end = strip.total_col();

    assert_eq!(strip.hit(end), None);
    // The screen right of the strip is where the `+` button lives.
    assert_eq!(strip.hit(end + NEW_TAB_BUTTON_WIDTH - 1), None);
}

#[test]
fn an_unread_alert_widens_its_card_and_shifts_the_next_one() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let quiet = widths(&terminals[..1], 0, &no_alerts())[0];
    let mut alerts = HashMap::new();
    alerts.insert("t1".to_string(), true);
    let loud = widths(&terminals[..1], 0, &alerts)[0];

    assert!(loud > quiet, "the alert icon takes two columns instead of one");
    let costs = widths(&terminals, 0, &no_alerts());
    let strip = frame_of(&costs, 0, 200);
    assert_eq!(strip.hit(quiet + 1), Some(1));
}

#[test]
fn a_strip_that_fits_shows_every_tab_and_says_nothing_else() {
    let terminals = vec![term("t1", &[]), term("t2", &[]), term("t3", &[])];
    let costs = widths(&terminals, 0, &no_alerts());

    let strip = frame_of(&costs, 0, 200);

    assert_eq!((strip.first(), strip.end()), (0, 3));
    assert_eq!(strip.left(), 0);
    assert_eq!(strip.right(), 0, "nothing is hidden, so there is no marker");
}

/// Reported: with more tabs than the window is wide, the newer ones were simply
/// never drawn. The strip now says how many stayed out on each side.
#[test]
fn a_strip_that_does_not_fit_says_how_many_tabs_stay_out_on_the_right() {
    let terminals = many(12);
    let costs = widths(&terminals, 0, &no_alerts());
    // Wide enough for a few cards and the button, not for twelve.
    let budget = 60;

    let strip = frame_of(&costs, 0, budget);

    assert!(strip.end() < terminals.len(), "some tabs stay out");
    assert_eq!(strip.first(), 0, "the window opens at the first tab");
    assert_eq!(strip.hidden_right(), terminals.len() - strip.end());
    assert!(
        strip.total_col() <= budget,
        "the markers and the cards stay inside the bar"
    );
}

/// The active tab is the one the user is typing in: it is never one of the tabs
/// that stays out.
#[test]
fn the_window_slides_to_keep_the_active_tab_in_view() {
    let terminals = many(12);
    let costs = widths(&terminals, terminals.len() - 1, &no_alerts());
    let last = terminals.len() - 1;

    let strip = frame_of(&costs, last, 60);

    assert_eq!(strip.end(), terminals.len(), "the window reaches the last tab");
    assert!(strip.first() > 0, "the tabs before it gave way");
    assert_eq!(strip.hidden_left(), strip.first());
    assert_eq!(strip.left(), marker_width(strip.hidden_left()));
}

/// Drawing and clicking read the same strip: a card the bar slid to the right is
/// clicked where it was drawn, not where it used to be.
#[test]
fn a_click_on_a_slid_strip_lands_on_the_tab_that_was_drawn() {
    let terminals = many(12);
    let costs = widths(&terminals, terminals.len() - 1, &no_alerts());
    let last = terminals.len() - 1;
    let strip = frame_of(&costs, last, 60);

    // The first drawn card starts right after the left marker and is hit there.
    let start = strip.left();
    assert_eq!(strip.hit(start), Some(strip.first()));
    assert_eq!(strip.hit(start + strip.width(strip.first()) - 1), Some(strip.first()));
    // The gap after it is not a tab, and neither is the marker.
    assert_eq!(strip.hit(start + strip.width(strip.first())), None);
    assert_eq!(strip.hit(0), None);
}

/// The markers are furniture, not tabs: a click on one selects nothing.
#[test]
fn a_click_on_a_marker_is_not_a_tab() {
    let terminals = many(12);
    let costs = widths(&terminals, terminals.len() - 1, &no_alerts());
    let strip = frame_of(&costs, terminals.len() - 1, 60);
    assert!(strip.left() > 0, "there is a left marker to click");

    for col in 0..strip.left() {
        assert_eq!(strip.hit(col), None);
    }
}

/// A tab wider than the whole bar used to leave the strip empty and the `+`
/// button gone. One card is still returned, cut by the layout.
#[test]
fn a_tab_wider_than_the_bar_is_still_part_of_the_window() {
    let widths = [20usize];

    let strip = frame_of(&widths, 0, 4);

    assert_eq!(strip.first(), 0);
    assert_eq!(strip.end(), 1, "one card comes back even when it does not fit");
}

/// Reported by a verifier: the renderer cut a card wider than the bar, but the
/// click test measured the card it was never drawn as, so the columns the `+`
/// button owns answered with that tab.
#[test]
fn a_card_cut_to_the_strip_is_clicked_where_it_ends() {
    let widths = [100usize];

    let strip = frame_of(&widths, 0, 80);

    assert_eq!(strip.width(0), 79, "the card leaves the gap after it free");
    assert_eq!(strip.hit(78), Some(0));
    assert_eq!(strip.hit(79), None, "the gap after the card is not the card");
    assert_eq!(strip.total_col(), 80, "and the strip ends exactly at the bar");
}

#[test]
fn the_markers_advertise_the_columns_they_cost() {
    assert_eq!(marker_width(0), 0, "nothing hidden, no marker");
    for hidden in [1usize, 9, 10, 11, 99, 100, 1000, usize::MAX] {
        assert_eq!(
            display_width(&marker(write_left_marker, hidden)),
            marker_width(hidden),
            "the left marker for {hidden} costs what it says"
        );
        assert_eq!(
            display_width(&marker(write_right_marker, hidden)),
            marker_width(hidden),
            "the right marker for {hidden} costs what it says"
        );
    }
    assert!(marker_width(12) > marker_width(9), "two digits cost one more column");
}

#[test]
fn an_empty_strip_draws_nothing_at_all() {
    let strip = frame_of(&[], 0, 80);

    assert_eq!((strip.first(), strip.end()), (0, 0));
    assert_eq!(strip.total_col(), 0);
}

/// The slide that brings a hidden tab into view is not supposed to walk there one
/// card at a time: on five hundred tabs that was four hundred and ninety passes
/// per frame. This pins the answer against the straightforward rule, so the fast
/// path cannot quietly pick a different window.
#[test]
fn the_slide_is_one_pass_and_lands_where_the_plain_rule_would() {
    // The plain rule: try every start, take the smallest whose window shows the
    // active tab.
    fn plain_window(anchor: usize, widths: &[usize], budget: usize) -> (usize, usize) {
        let len = widths.len();
        let left = marker_width(anchor);
        let mut end = anchor;
        let mut used = left;
        while end < len {
            let right = match end + 1 < len {
                true => marker_width(len - end - 1),
                false => 0,
            };
            if used + widths[end] + 1 + right > budget {
                break;
            }
            used += widths[end] + 1;
            end += 1;
        }
        (anchor, if end == anchor { anchor + 1 } else { end })
    }

    fn plain(widths: &[usize], active: usize, budget: usize) -> (usize, usize) {
        let len = widths.len();
        if len == 0 {
            return (0, 0);
        }
        let active = active.min(len - 1);
        if widths.iter().map(|w| w + 1).sum::<usize>() <= budget {
            return (0, len);
        }
        let mut first = 0;
        loop {
            let window = plain_window(first, widths, budget);
            if active < window.1 || first >= active {
                return window;
            }
            first += 1;
        }
    }

    for count in [1usize, 2, 7, 12, 40, 500] {
        let widths = vec![6usize; count];
        for budget in [10usize, 24, 56, 120] {
            for active in [0, count / 2, count - 1] {
                let fast = fit(&widths, active, budget);
                let slow = plain(&widths, active, budget);
                assert_eq!(
                    (fast.first, fast.end),
                    slow,
                    "{count} tabs of 6 on {budget} columns, active {active}"
                );
            }
        }
    }
}

#[test]
fn the_top_bar_is_row_zero_and_the_bottom_bar_is_the_last_row() {
    assert_eq!(tab_bar_row(TabBarPosition::Top, 40), 0);
    assert_eq!(tab_bar_row(TabBarPosition::Bottom, 40), 39);
    assert_eq!(tab_bar_row(TabBarPosition::Bottom, 0), 0);
}

#[test]
fn dragging_a_tab_forward_and_back_moves_exactly_that_tab() {
    let mut terminals = vec![term("t1", &[]), term("t2", &[]), term("t3", &[])];

    assert_eq!(move_tab(&mut terminals, 0, 2), Some(2));
    let order: Vec<&str> = terminals.iter().map(|t| t.address.as_str()).collect();
    assert_eq!(order, ["t2", "t3", "t1"]);

    assert_eq!(move_tab(&mut terminals, 2, 0), Some(0));
    let order: Vec<&str> = terminals.iter().map(|t| t.address.as_str()).collect();
    assert_eq!(order, ["t1", "t2", "t3"]);
}

#[test]
fn dragging_onto_itself_or_out_of_range_changes_nothing() {
    let mut terminals = vec![term("t1", &[]), term("t2", &[])];

    assert_eq!(move_tab(&mut terminals, 1, 1), None);
    assert_eq!(move_tab(&mut terminals, 0, 5), None);
    assert_eq!(move_tab(&mut terminals, 5, 0), None);
    let order: Vec<&str> = terminals.iter().map(|t| t.address.as_str()).collect();
    assert_eq!(order, ["t1", "t2"]);
}

#[test]
fn order_writes_touch_only_the_tabs_whose_position_changed() {
    let terminals = vec![
        term("t1", &[(ORDER_LABEL, "0")]),
        term("t2", &[(ORDER_LABEL, "2")]),
        term("t3", &[]),
    ];

    assert_eq!(
        order_writes(&terminals),
        vec![
            ("t2".to_string(), "1".to_string()),
            ("t3".to_string(), "2".to_string()),
        ],
        "a tab that already says where it is costs no write"
    );
}

#[test]
fn the_persisted_order_wins_over_the_core_order() {
    let mut terminals = vec![
        // `events.subscribe` reports them by address; the label says where the
        // user put them.
        term("t1", &[(ORDER_LABEL, "2")]),
        term("t2", &[(ORDER_LABEL, "0")]),
        term("t3", &[(ORDER_LABEL, "1")]),
    ];

    sort_by_order(&mut terminals);

    let order: Vec<&str> = terminals.iter().map(|t| t.address.as_str()).collect();
    assert_eq!(order, ["t2", "t3", "t1"]);
}

#[test]
fn tabs_never_dragged_stay_at_the_end_in_their_own_order() {
    let mut terminals = vec![
        term("t1", &[]),
        term("t2", &[(ORDER_LABEL, "1")]),
        term("t3", &[]),
        term("t4", &[(ORDER_LABEL, "0")]),
    ];

    sort_by_order(&mut terminals);

    let order: Vec<&str> = terminals.iter().map(|t| t.address.as_str()).collect();
    assert_eq!("t4 t2 t1 t3".split(' ').collect::<Vec<_>>(), order);
}

#[test]
fn a_committed_rename_is_what_the_tab_shows() {
    let mut terminals = [term("t1", &[])];

    apply_labels(&mut terminals[0], &single_label(NAME_LABEL, "build"));
    assert_eq!(terminals[0].display_name(), "build");

    // An empty value removes the label, so the tab shows its own name again.
    apply_labels(&mut terminals[0], &single_label(NAME_LABEL, ""));
    assert!(!terminals[0].labels.contains_key(NAME_LABEL));
    assert_eq!(terminals[0].display_name(), "shell-t1");
}

#[test]
fn a_rename_event_keeps_the_other_labels() {
    let mut terminals = [term(
        "t1",
        &[("herdr.space", "work"), (ORDER_LABEL, "0")],
    )];

    apply_labels(&mut terminals[0], &single_label(NAME_LABEL, "renamed"));

    assert_eq!(terminals[0].labels.get("herdr.space").map(String::as_str), Some("work"));
    assert_eq!(terminals[0].labels.get(ORDER_LABEL).map(String::as_str), Some("0"));
    assert_eq!(terminals[0].display_name(), "renamed");
}

/// Reported: with five tabs, `Ctrl+A` `9` did nothing. The digits are positions,
/// and past the last one they mean "the end".
#[test]
fn a_number_past_the_last_tab_lands_on_the_last_one() {
    assert_eq!(tab_index_for(0, 5), Some(0), "1 is the first tab");
    assert_eq!(tab_index_for(4, 5), Some(4));
    assert_eq!(tab_index_for(8, 5), Some(4), "9 on five tabs is the last one");
    assert_eq!(tab_index_for(9, 5), Some(4), "0 is the tenth, so the last one");
    assert_eq!(tab_index_for(0, 0), None, "no tabs, nowhere to go");
}

fn named(address: &str, name: &str, state: &str) -> Terminal {
    serde_json::from_value(serde_json::json!({
        "address": address,
        "name": name,
        "title": "",
        "state": state,
        "labels": {},
    }))
    .expect("valid terminal json")
}

/// A name is an address, a label is a title: a label that repeats another live
/// terminal's name would make one tab answer for another.
#[test]
fn a_label_may_not_repeat_the_name_of_another_live_tab() {
    let holder = named("t1", "demo-w", "live");
    let other = named("t2", "demo-lead", "live");

    assert_eq!(
        name_holder([&holder, &other], None, "demo-w").map(|term| term.address.as_str()),
        Some("t1")
    );
    assert!(
        name_holder([&holder, &other], Some("t1"), "demo-w").is_none(),
        "a tab may keep its own name"
    );
    assert_eq!(
        name_holder([&holder, &other], None, "demo-lead").map(|term| term.address.as_str()),
        Some("t2")
    );
    assert!(name_holder([&holder, &other], None, "demo-x").is_none());
    assert!(name_holder([&holder, &other], None, "").is_none());
}

#[test]
fn a_finished_tab_holds_no_name() {
    let dead = named("t1", "demo-w", "finished");

    assert!(name_holder([&dead], None, "demo-w").is_none());
}

/// A name is unique across the whole core: the tab holding it can live in a space
/// this window does not show, so the check has to ask the core, not the strip.
#[test]
fn a_name_held_outside_this_space_is_still_taken() {
    let visible = vec![term("t1", &[])];
    let mut core: HashMap<String, String> = HashMap::new();
    core.insert("demo-w".to_string(), "t9".to_string());

    assert!(name_is_taken(&visible, Some(&core), None, "demo-w"));
    assert!(!name_is_taken(&visible, Some(&core), Some("t9"), "demo-w"));
    assert!(!name_is_taken(&visible, Some(&core), None, "demo-lead"));
    assert!(!name_is_taken(&visible, None, None, ""));

    // Until the answer arrives the strip checks what it can see, and it sees no
    // such name: the editor is opened with an empty buffer, so nothing is committed
    // on this answer alone.
    assert!(!name_is_taken(&visible, None, None, "demo-w"));
}
