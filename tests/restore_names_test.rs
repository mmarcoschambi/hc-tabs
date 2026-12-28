//! Which name a restored tab comes back with.
//!
//! The core has no `terminal.rename`: a name is set by `terminal.run` and never
//! changes. A tab renamed in the strip therefore keeps the label as its name for
//! `hc`, but a tab that never had a name can still be given the one its label
//! shows when it is re-created — that is the only moment a name can be born.

use std::collections::HashMap;

use hc_tabs::newterm::taken_names;
use hc_tabs::protocol::types::Terminal;
use hc_tabs::restore::{assign_names, RestorePlan};

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

fn recreate(label: Option<&str>, name: Option<&str>) -> RestorePlan {
    let mut labels = HashMap::new();
    if let Some(label) = label {
        labels.insert("herdr.tab".to_string(), label.to_string());
    }
    RestorePlan::Recreate {
        argv: None,
        line: Some("pi -c".to_string()),
        cwd: None,
        labels,
        name: name.map(str::to_string),
    }
}

fn plan_name(plan: &RestorePlan) -> Option<String> {
    match plan {
        RestorePlan::Recreate { name, .. } => name.clone(),
        other => panic!("expected a Recreate, got {other:?}"),
    }
}

/// The dead terminal a plan replaces, with the label the user reads on the tab.
const FINISHED_TAB: &str = r#"{
  "address": "t32", "title": "pi", "state": "finished", "reason": "killed",
  "labels": {"herdr.agent": "pi", "herdr.space": "demo", "herdr.tab": "demo-w"}
}"#;

#[test]
fn a_restored_tab_takes_the_name_its_label_shows() {
    let dead = term(FINISHED_TAB);
    let mut plans = vec![("t32".to_string(), recreate(Some("demo-w"), None))];

    assign_names(&mut plans, &taken_names([&dead]));

    assert_eq!(
        plan_name(&plans[0].1),
        Some("demo-w".to_string()),
        "a tab that only had a label comes back addressable by that name"
    );
}

#[test]
fn the_name_a_tab_already_had_wins_over_its_label() {
    let dead = term(FINISHED_TAB);
    let mut plans = vec![(
        "t32".to_string(),
        recreate(Some("projcc-lead"), Some("proj-main")),
    )];

    assign_names(&mut plans, &taken_names([&dead]));

    assert_eq!(
        plan_name(&plans[0].1),
        Some("proj-main".to_string()),
        "the name it was born with is the one its processes answer to"
    );
}

/// Names are unique across the whole core, not per space: the tab holding one
/// can be one this window never shows.
#[test]
fn a_name_a_live_terminal_holds_is_not_reused_whatever_its_space() {
    let live = term(
        r#"{"address": "t1", "state": "live", "name": "demo-w",
            "labels": {"herdr.tab": "demo-w", "herdr.space": "another-space"}}"#,
    );
    let mut plans = vec![("t32".to_string(), recreate(Some("demo-w"), None))];

    assign_names(&mut plans, &taken_names([&live]));

    assert_eq!(
        plan_name(&plans[0].1),
        None,
        "the core refuses a name a live terminal holds, and the tab would be lost"
    );
}

/// The dead terminal is the one being replaced, so its own name is free: only a
/// live one counts.
#[test]
fn the_finished_terminal_a_plan_replaces_does_not_hold_its_name() {
    let dead = term(
        r#"{"address": "t32", "state": "finished", "name": "issue-phys229",
            "labels": {"herdr.tab": "issue-phys229"}}"#,
    );
    let mut plans = vec![("t32".to_string(), recreate(Some("issue-phys229"), None))];

    assign_names(&mut plans, &taken_names([&dead]));

    assert_eq!(plan_name(&plans[0].1), Some("issue-phys229".to_string()));
}

#[test]
fn two_tabs_renamed_alike_do_not_fight_for_one_name() {
    let dead = term(FINISHED_TAB);
    let mut plans = vec![
        ("t32".to_string(), recreate(Some("demo-w"), None)),
        ("t33".to_string(), recreate(Some("demo-w"), None)),
    ];

    assign_names(&mut plans, &taken_names([&dead]));

    assert_eq!(plan_name(&plans[0].1), Some("demo-w".to_string()));
    assert_eq!(
        plan_name(&plans[1].1),
        None,
        "the second one would get `name_taken` and never be restored"
    );
}

#[test]
fn a_label_that_is_not_a_slug_is_not_a_name() {
    let dead = term(FINISHED_TAB);
    for label in ["Demo W", "demo.w", "demo/w", ""] {
        let mut plans = vec![("t32".to_string(), recreate(Some(label), None))];
        assign_names(&mut plans, &taken_names([&dead]));
        assert_eq!(plan_name(&plans[0].1), None, "{label:?} is not a name");
    }
}

#[test]
fn a_plan_that_types_into_a_live_tab_is_left_alone() {
    let dead = term(FINISHED_TAB);
    let mut plans = vec![(
        "t2q".to_string(),
        RestorePlan::SendLine {
            terminal: "t2q".to_string(),
            line: "pi -c".to_string(),
            cwd: None,
        },
    )];

    assign_names(&mut plans, &taken_names([&dead]));

    assert!(
        matches!(&plans[0].1, RestorePlan::SendLine { terminal, .. } if terminal == "t2q"),
        "the terminal is alive: it already has whatever name it was created with"
    );
}
