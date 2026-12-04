//! The tab strip: which card a click lands on, what a rename stores, and the
//! order a drag has to survive a restart with.
//!
//! Reported defects: the bottom tab bar could not be clicked at all (the hit test
//! hardcoded row 0 and `TabBarPosition::Top`), and there was no way to rename or
//! reorder a tab even though `herdr.tab` and a label could carry both.

use std::collections::HashMap;

use hc_tabs::protocol::types::Terminal;
use hc_tabs::render::TabBarPosition;
use hc_tabs::tabstrip::{
    apply_labels, hit_test_tab, move_tab, order_writes, single_label, sort_by_order, tab_bar_row,
    tab_index_for, tabs_end_col, NAME_LABEL, NEW_TAB_BUTTON_WIDTH, ORDER_LABEL,
};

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

#[test]
fn a_click_on_the_first_card_selects_the_first_tab() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let alerts = no_alerts();

    assert_eq!(hit_test_tab(0, &terminals, 0, &alerts, 0), Some(0));
    assert_eq!(hit_test_tab(4, &terminals, 0, &alerts, 0), Some(0));
}

#[test]
fn a_click_past_the_first_gap_selects_the_second_tab() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let alerts = no_alerts();
    let end = tabs_end_col(&terminals[..1], 0, &alerts, 0);

    // The last column before `end` is the one-column gap between the cards.
    assert_eq!(hit_test_tab(end - 1, &terminals, 0, &alerts, 0), None);
    assert_eq!(hit_test_tab(end, &terminals, 0, &alerts, 0), Some(1));
}

#[test]
fn a_click_after_the_last_card_is_not_a_tab() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let alerts = no_alerts();
    let end = tabs_end_col(&terminals, 1, &alerts, 0);

    assert_eq!(hit_test_tab(end, &terminals, 1, &alerts, 0), None);
    // The screen right of the strip is where the `+` button lives.
    assert!(hit_test_tab(end + NEW_TAB_BUTTON_WIDTH - 1, &terminals, 1, &alerts, 0).is_none());
}

#[test]
fn an_unread_alert_widens_its_card_and_shifts_the_next_one() {
    let terminals = vec![term("t1", &[]), term("t2", &[])];
    let quiet = tabs_end_col(&terminals[..1], 0, &no_alerts(), 0);
    let mut alerts = HashMap::new();
    alerts.insert("t1".to_string(), true);
    let loud = tabs_end_col(&terminals[..1], 0, &alerts, 0);

    assert!(loud > quiet, "the alert icon takes two columns instead of one");
    assert_eq!(hit_test_tab(quiet + 1, &terminals, 0, &no_alerts(), 0), Some(1));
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
