//! The document the herdr app reads, reconciled with the tabs hc-tabs shows.
//!
//! Two clients write that document (the app when you create or move something
//! there, hc-tabs when you create, rename, reorder or close a tab), so the
//! projection has to be incremental: it keeps groupings the app made and only
//! reconciles what differs.

use hc_tabs::protocol::types::Terminal;
use hc_tabs::spaces_doc::{merge, rename_conflict, Rename, RenameError};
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

    let doc = merge(&json!({}), &terminals, None).0;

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
    let current = json!({"spaces": [{"id": "sp1", "name": "PROJ", "folder": "C:/work", "tabs": [
        {"id": "tb1", "name": "proj-main", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1w"}},
            {"id": "p2", "type": "block", "content": {"terminal": "t6c"}}
        ]}}
    ]}]});
    let terminals = vec![term("t1w", "PROJ", None, None), term("t6c", "PROJ", None, None)];

    let doc = merge(&current, &terminals, None).0;

    assert_eq!(tab_names(&doc, "PROJ"), ["proj-main"]);
    assert_eq!(
        tab_terminals(&doc, "PROJ"),
        vec![vec!["t1w".to_string(), "t6c".to_string()]]
    );
    // And the space keeps what the app gave it.
    assert_eq!(doc["spaces"][0]["id"], json!("sp1"));
    assert_eq!(doc["spaces"][0]["folder"], json!("C:/work"));
}

#[test]
fn a_rename_lands_in_the_app_and_a_grouping_keeps_its_name() {
    let current = json!({"spaces": [{"id": "sp1", "name": "demo", "folder": "", "tabs": [
        {"id": "tb1", "name": "old", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1"}}
        ]}},
        {"id": "tb2", "name": "grupo", "root": {"id": "tb2", "type": "row", "children": [
            {"id": "p2", "type": "block", "content": {"terminal": "t2"}},
            {"id": "p3", "type": "block", "content": {"terminal": "t3"}}
        ]}}
    ]}]});
    let terminals = vec![
        term("t1", "demo", Some("renombrado"), None),
        term("t2", "demo", Some("otro"), None),
        term("t3", "demo", None, None),
    ];

    let doc = merge(&current, &terminals, None).0;

    assert_eq!(tab_names(&doc, "demo"), ["renombrado", "grupo"]);
}

#[test]
fn a_closed_terminal_takes_its_tab_with_it() {
    let current = json!({"spaces": [{"id": "sp1", "name": "demo", "folder": "", "tabs": [
        {"id": "tb1", "name": "vivo", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1"}}
        ]}},
        {"id": "tb2", "name": "muerto", "root": {"id": "tb2", "type": "row", "children": [
            {"id": "p2", "type": "block", "content": {"terminal": "t9"}}
        ]}}
    ]}]});

    let doc = merge(&current, &[term("t1", "demo", Some("vivo"), None)], None).0;

    assert_eq!(tab_names(&doc, "demo"), ["vivo"]);
}

#[test]
fn a_space_with_no_terminal_left_disappears() {
    let current = json!({"spaces": [
        {"id": "sp1", "name": "demo", "folder": "", "tabs": [
            {"id": "tb1", "name": "x", "root": {"id": "tb1", "type": "row", "children": [
                {"id": "p1", "type": "block", "content": {"terminal": "t9"}}
            ]}}
        ]},
        {"id": "sp2", "name": "otro", "folder": "", "tabs": []}
    ]});

    let doc = merge(&current, &[], None).0;

    assert!(names(&doc).is_empty(), "no terminals, no spaces: {doc}");
}

#[test]
fn a_terminal_in_a_new_space_creates_it_with_its_folder() {
    let current = json!({"spaces": [{"id": "sp1", "name": "demo", "folder": "", "tabs": []}]});
    let terminals = vec![term("t1", "demo", None, None), term("t7", "nuevo", Some("agent"), None)];

    let doc = merge(&current, &terminals, None).0;

    assert_eq!(names(&doc), ["demo", "nuevo"]);
    assert_eq!(tab_names(&doc, "nuevo"), ["agent"]);
    assert_eq!(doc["spaces"][1]["folder"], json!("C:/dev/hc-tabs"));
}

#[test]
fn a_tab_without_a_space_is_left_out() {
    let mut orphan = term("t5", "demo", None, None);
    orphan.labels.remove("herdr.space");

    let doc = merge(&json!({}), &[orphan], None).0;

    assert!(names(&doc).is_empty(), "the app has nowhere to show it: {doc}");
}

#[test]
fn every_tab_and_block_has_the_shape_the_app_writes() {
    let doc = merge(&json!({}), &[term("t1", "demo", Some("uno"), None)], None).0;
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
        term("t1", "demo", Some("uno"), Some(0)),
        term("t2", "demo", Some("dos"), Some(1)),
        term("t3", "proj", None, None),
    ];

    let once = merge(&json!({}), &terminals, None).0;
    let twice = merge(&once, &terminals, None).0;

    assert_eq!(once, twice, "the projection is idempotent");
}

/// A space the app already has: the folder and the id the app gave it, a tab with a
/// nested split, and the terminals now labelled with the new name.
fn a_document_with_a_split() -> (Value, Value) {
    let space = json!({"id": "sp1", "name": "demo-bloqueo", "folder": "D:/demo", "tabs": [
        {"id": "tb1", "name": "kanban", "root": {"id": "tb1", "type": "row", "children": [
            {"id": "p1", "type": "block", "content": {"terminal": "t1"}},
            {"id": "pn", "type": "row", "children": [
                {"id": "p2", "type": "block", "content": {"terminal": "t2"}},
                {"id": "p3", "type": "block", "content": {"terminal": "t3"}}
            ]}
        ]}}
    ]});
    (json!({"spaces": [space.clone()]}), space)
}

/// A rename is not a delete plus a create: the space keeps the id and the folder the
/// app gave it, and a split layout survives the merge untouched.
#[test]
fn renaming_a_space_keeps_its_id_its_folder_and_its_split() {
    let (current, original_space) = a_document_with_a_split();
    let terminals = vec![
        term("t1", "demo", Some("kanban"), None),
        term("t2", "demo", None, None),
        term("t3", "demo", None, None),
    ];
    let rename = Rename {
        from: "demo-bloqueo".to_string(),
        to: "demo".to_string(),
    };

    let (doc, refusal) = merge(&current, &terminals, Some(&rename));

    assert_eq!(refusal, None, "nothing to refuse: {doc}");
    assert_eq!(names(&doc), ["demo"], "one space, renamed: {doc}");
    assert_eq!(doc["spaces"][0]["id"], json!("sp1"), "same id the app had");
    assert_eq!(
        doc["spaces"][0]["folder"],
        json!("D:/demo"),
        "the folder the app assigned survives; it is not rebuilt from a cwd"
    );
    // The tab is exactly what it was: same id, same nested split, same blocks.
    assert_eq!(
        doc["spaces"][0]["tabs"][0], original_space["tabs"][0],
        "the layout is carried over, not rebuilt: {doc}"
    );
}

/// The target already answers to someone else. Folding the two would lose the id and
/// folder of both, so nothing is written at all.
#[test]
fn a_rename_onto_a_taken_name_is_refused_and_writes_nothing() {
    let current = json!({"spaces": [
        {"id": "sp1", "name": "demo-bloqueo", "folder": "D:/demo", "tabs": []},
        {"id": "sp2", "name": "demo", "folder": "C:/dev", "tabs": []}
    ]});
    let terminals = vec![term("t1", "demo", Some("uno"), None)];
    let rename = Rename {
        from: "demo-bloqueo".to_string(),
        to: "demo".to_string(),
    };

    let (doc, refusal) = merge(&current, &terminals, Some(&rename));

    assert_eq!(
        refusal,
        Some(RenameError::Taken("demo".to_string())),
        "the caller has to hear about it: {doc}"
    );
    assert_eq!(doc, current, "a refused rename writes nothing");
}

/// The document never knew the old name: there is nothing to carry over, so the new
/// one is created from the labels exactly as any other space would be.
#[test]
fn a_rename_of_a_space_the_document_never_had_creates_the_new_name() {
    let terminals = vec![term("t1", "demo", Some("uno"), None)];
    let rename = Rename {
        from: "demo-bloqueo".to_string(),
        to: "demo".to_string(),
    };

    let (doc, refusal) = merge(&json!({}), &terminals, Some(&rename));

    assert_eq!(refusal, None, "nothing to preserve, nothing to refuse: {doc}");
    assert_eq!(names(&doc), ["demo"]);
    assert_eq!(tab_names(&doc, "demo"), ["uno"]);
}

/// Merging with no rename in hand keeps settling: a second pass over its own output
/// changes nothing, which is what stops the publisher from writing on every event.
#[test]
fn merging_without_a_rename_never_changes_its_own_output() {
    let current = a_document_with_a_split().0;
    let terminals = vec![
        term("t1", "demo-bloqueo", Some("kanban"), None),
        term("t2", "demo-bloqueo", None, None),
        term("t3", "demo-bloqueo", None, None),
    ];

    let once = merge(&current, &terminals, None).0;
    let twice = merge(&once, &terminals, None).0;

    assert_eq!(once, twice, "the projection is idempotent");
    assert_eq!(once, current, "and it had nothing to change here");
}

/// What the command checks before it writes a single label: the name is usable, and
/// it is neither the space itself nor one that already exists.
#[test]
fn a_rename_is_validated_before_anything_is_written() {
    let current = json!({"spaces": [
        {"id": "sp1", "name": "demo-bloqueo", "folder": "D:/demo", "tabs": []},
        {"id": "sp2", "name": "archivado", "folder": "C:/dev", "tabs": []}
    ]});
    let terminals = vec![
        term("t1", "demo-bloqueo", None, None),
        term("t2", "proj", None, None),
    ];
    let rename = |from: &str, to: &str| Rename {
        from: from.to_string(),
        to: to.to_string(),
    };

    assert_eq!(
        rename_conflict(&current, &terminals, &rename("demo-bloqueo", "  ")),
        Some(RenameError::Empty)
    );
    assert_eq!(
        rename_conflict(&current, &terminals, &rename("demo-bloqueo", "demo-bloqueo")),
        Some(RenameError::Unchanged)
    );
    // A name the document has, even when no live terminal carries it.
    assert_eq!(
        rename_conflict(&current, &terminals, &rename("demo-bloqueo", "archivado")),
        Some(RenameError::Taken("archivado".to_string()))
    );
    // A name another terminal already carries, before any relabelling.
    assert_eq!(
        rename_conflict(&current, &terminals, &rename("demo-bloqueo", "proj")),
        Some(RenameError::Taken("proj".to_string()))
    );
    // Nothing carries the old name: there is no space to rename.
    assert_eq!(
        rename_conflict(&current, &terminals, &rename("no-existe", "otro")),
        Some(RenameError::Missing("no-existe".to_string()))
    );
    // A name nobody uses, in labels or in the document.
    assert_eq!(
        rename_conflict(&current, &terminals, &rename("demo-bloqueo", "demo")),
        None
    );
}

/// Asking a space for the name it already has is not an edit, and must not come back
/// as a collision: the intent is dropped before the document is checked.
#[test]
fn a_rename_onto_its_own_name_is_not_a_collision() {
    let (current, _) = a_document_with_a_split();
    let terminals = vec![
        term("t1", "demo-bloqueo", Some("kanban"), None),
        term("t2", "demo-bloqueo", None, None),
        term("t3", "demo-bloqueo", None, None),
    ];
    let rename = Rename {
        from: "demo-bloqueo".to_string(),
        to: "demo-bloqueo".to_string(),
    };

    let (doc, refusal) = merge(&current, &terminals, Some(&rename));

    assert_eq!(refusal, None, "not a collision, just nothing to do: {doc}");
    assert_eq!(doc, merge(&current, &terminals, None).0);
}
