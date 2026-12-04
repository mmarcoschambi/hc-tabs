//! The document the herdr app reads, reconciled with the tabs hc-tabs shows.
//!
//! Two clients write that document (the app when you create or move something
//! there, hc-tabs when you create, rename, reorder or close a tab), so the
//! projection has to be incremental: it keeps groupings the app made and only
//! reconciles what differs.

use hc_tabs::protocol::types::Terminal;
use hc_tabs::spaces_doc::merge;
use serde_json::{json, Value};

fn term(address: &str, space: &str, tab: Option<&str>, order: Option<u32>) -> Terminal {
    let mut labels = serde_json::Map::new();
    labels.insert("herdr.space".to_string(), json!(space));
    if let Some(tab) = tab {
        labels.insert("herdr.tab".to_string(), json!(tab));
    }
    if let Some(order) = order {
        labels.insert("herdr.order".to_string(), json!(order.to_string()));
    }
    serde_json::from_value(json!({
        "address": address, "state": "live", "labels": labels,
        "cwd": "C:/dev/hc-tabs",
    }))
    .expect("terminal json")
}

fn names(doc: &Value) -> Vec<String> {
    doc["spaces"]
        .as_array()
        .expect("spaces")
        .iter()
        .map(|space| space["name"].as_str().unwrap_or("").to_string())
        .collect()
}

fn tab_names(doc: &Value, space: &str) -> Vec<String> {
    doc["spaces"]
        .as_array()
        .expect("spaces")
        .iter()
        .find(|s| s["name"] == json!(space))
        .map(|s| {
            s["tabs"]
                .as_array()
                .expect("tabs")
                .iter()
                .map(|t| t["name"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn tab_terminals(doc: &Value, space: &str) -> Vec<Vec<String>> {
    doc["spaces"]
        .as_array()
        .expect("spaces")
        .iter()
        .find(|s| s["name"] == json!(space))
        .map(|s| {
            s["tabs"]
                .as_array()
                .expect("tabs")
                .iter()
                .map(|t| {
                    t["root"]["children"]
                        .as_array()
                        .expect("children")
                        .iter()
                        .map(|c| c["content"]["terminal"].as_str().unwrap_or("").to_string())
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn an_empty_document_gets_a_space_and_a_tab_per_terminal_in_order() {
    let terminals = vec![
        term("t2", "work", Some("second"), Some(1)),
        term("t1", "work", Some("first"), Some(0)),
    ];

    let doc = merge(&json!({}), &terminals);

    assert_eq!(names(&doc), ["work"]);
    assert_eq!(tab_names(&doc, "work"), ["first", "second"]);
    assert_eq!(
        tab_terminals(&doc, "work"),
        vec![vec!["t1".to_string()], vec!["t2".to_string()]]
    );
}

#[test]
fn a_grouping_the_app_made_is_kept() {
    // The app put two terminals in one tab; the merge must not split them.
    let current = json!({"spaces": [{"id": "sp1", "name": "FACU", "folder": "C:/work", "tabs": [
        {"id": "tb1", "name": "facu-main", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1w"}},
            {"id": "p2", "type": "block", "content": {"terminal": "t6c"}}
        ]}}
    ]}]});
    let terminals = vec![term("t1w", "FACU", None, None), term("t6c", "FACU", None, None)];

    let doc = merge(&current, &terminals);

    assert_eq!(tab_names(&doc, "FACU"), ["facu-main"]);
    assert_eq!(
        tab_terminals(&doc, "FACU"),
        vec![vec!["t1w".to_string(), "t6c".to_string()]]
    );
    // And the space keeps what the app gave it.
    assert_eq!(doc["spaces"][0]["id"], json!("sp1"));
    assert_eq!(doc["spaces"][0]["folder"], json!("C:/work"));
}

#[test]
fn a_rename_lands_in_the_app_and_a_grouping_keeps_its_name() {
    let current = json!({"spaces": [{"id": "sp1", "name": "loom", "folder": "", "tabs": [
        {"id": "tb1", "name": "old", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1"}}
        ]}},
        {"id": "tb2", "name": "grupo", "root": {"id": "tb2", "type": "row", "children": [
            {"id": "p2", "type": "block", "content": {"terminal": "t2"}},
            {"id": "p3", "type": "block", "content": {"terminal": "t3"}}
        ]}}
    ]}]});
    let terminals = vec![
        term("t1", "loom", Some("renombrado"), None),
        term("t2", "loom", Some("otro"), None),
        term("t3", "loom", None, None),
    ];

    let doc = merge(&current, &terminals);

    assert_eq!(tab_names(&doc, "loom"), ["renombrado", "grupo"]);
}

#[test]
fn a_closed_terminal_takes_its_tab_with_it() {
    let current = json!({"spaces": [{"id": "sp1", "name": "loom", "folder": "", "tabs": [
        {"id": "tb1", "name": "vivo", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1"}}
        ]}},
        {"id": "tb2", "name": "muerto", "root": {"id": "tb2", "type": "row", "children": [
            {"id": "p2", "type": "block", "content": {"terminal": "t9"}}
        ]}}
    ]}]});

    let doc = merge(&current, &[term("t1", "loom", Some("vivo"), None)]);

    assert_eq!(tab_names(&doc, "loom"), ["vivo"]);
}

#[test]
fn a_space_with_no_terminal_left_disappears() {
    let current = json!({"spaces": [
        {"id": "sp1", "name": "loom", "folder": "", "tabs": [
            {"id": "tb1", "name": "x", "root": {"id": "tb1", "type": "row", "children": [
                {"id": "p1", "type": "block", "content": {"terminal": "t9"}}
            ]}}
        ]},
        {"id": "sp2", "name": "otro", "folder": "", "tabs": []}
    ]});

    let doc = merge(&current, &[]);

    assert!(names(&doc).is_empty(), "no terminals, no spaces: {doc}");
}

#[test]
fn a_terminal_in_a_new_space_creates_it_with_its_folder() {
    let current = json!({"spaces": [{"id": "sp1", "name": "loom", "folder": "", "tabs": []}]});
    let terminals = vec![term("t1", "loom", None, None), term("t7", "nuevo", Some("agent"), None)];

    let doc = merge(&current, &terminals);

    assert_eq!(names(&doc), ["loom", "nuevo"]);
    assert_eq!(tab_names(&doc, "nuevo"), ["agent"]);
    assert_eq!(doc["spaces"][1]["folder"], json!("C:/dev/hc-tabs"));
}

#[test]
fn a_tab_without_a_space_is_left_out() {
    let mut orphan = term("t5", "loom", None, None);
    orphan.labels.remove("herdr.space");

    let doc = merge(&json!({}), &[orphan]);

    assert!(names(&doc).is_empty(), "the app has nowhere to show it: {doc}");
}

#[test]
fn every_tab_and_block_has_the_shape_the_app_writes() {
    let doc = merge(&json!({}), &[term("t1", "loom", Some("uno"), None)]);
    let tab = &doc["spaces"][0]["tabs"][0];

    assert_eq!(tab["id"], tab["root"]["id"], "the tab is the root node");
    assert_eq!(tab["root"]["type"], json!("row"));
    assert_eq!(tab["root"]["children"][0]["type"], json!("block"));
    assert_eq!(
        tab["id"].as_str().map(str::len),
        Some(32),
        "32-hex ids, as the app writes them"
    );
}

/// Merging has to settle: a second pass over its own output must change nothing,
/// or every event would look like a document change.
#[test]
fn merging_twice_changes_nothing_the_second_time() {
    let terminals = vec![
        term("t1", "loom", Some("uno"), Some(0)),
        term("t2", "loom", Some("dos"), Some(1)),
        term("t3", "facu", None, None),
    ];

    let once = merge(&json!({}), &terminals);
    let twice = merge(&once, &terminals);

    assert_eq!(once, twice, "the projection is idempotent");
}
