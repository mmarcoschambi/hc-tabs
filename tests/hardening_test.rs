//! Robustness at the two edges the review called out.
//!
//! On the wire: a frame header is nine unchecked bytes, and `vec![0u8; len]` trusted
//! it, so a corrupt header could ask for four gigabytes and abort the client before a
//! byte of payload arrived. In the document: `merge` rebuilt the JSON object from
//! `spaces` alone, dropping every other top-level key the app owns, and rebuilt each
//! tab as one flat row, so a split the app made lost its shape and its nested
//! terminals came back as extra tabs.

use serde_json::{json, Value};

use hc_tabs::protocol::frame::{Frame, MAX_PAYLOAD_LEN};
use hc_tabs::protocol::types::Terminal;
use hc_tabs::spaces_doc::merge;

fn term(address: &str, space: &str) -> Terminal {
    let mut labels = serde_json::Map::new();
    labels.insert("herdr.space".to_string(), json!(space));
    serde_json::from_value(json!({
        "address": address, "state": "live", "labels": labels,
        "cwd": "C:/dev/hc-tabs",
    }))
    .expect("terminal json")
}

#[test]
fn a_header_that_declares_more_than_the_protocol_carries_is_rejected() {
    assert_eq!(
        Frame::checked_len(MAX_PAYLOAD_LEN as u32).expect("the limit itself fits"),
        MAX_PAYLOAD_LEN
    );

    let too_big = Frame::checked_len(MAX_PAYLOAD_LEN as u32 + 1).expect_err("one byte over");
    assert_eq!(too_big.kind(), std::io::ErrorKind::InvalidData);

    // The case that matters: four gigabytes of request from nine bytes of header.
    assert!(Frame::checked_len(u32::MAX).is_err());
}

#[test]
fn the_merge_keeps_the_top_level_keys_it_does_not_own() {
    let current = json!({"version": 2, "ui": {"theme": "dark"}, "spaces": []});

    let doc = merge(&current, &[term("t1", "work")], None).0;

    assert_eq!(doc["version"], json!(2), "a version the app wrote survives");
    assert_eq!(doc["ui"]["theme"], json!("dark"), "and so does its ui state");
    assert_eq!(
        doc["spaces"].as_array().map(Vec::len),
        Some(1),
        "and the space is still written"
    );
}

#[test]
fn a_nested_split_keeps_its_layout_and_does_not_spawn_a_second_tab() {
    let current = json!({"spaces": [{
        "id": "s1", "name": "work", "folder": "C:/dev/proj",
        "tabs": [{
            "id": "tab1", "name": "two-panes",
            "root": {"id": "tab1", "type": "column", "children": [
                {"content": {"terminal": "t1"}},
                {"id": "r2", "type": "row", "children": [{"content": {"terminal": "t2"}}]}
            ]}
        }]
    }]});

    let doc = merge(&current, &[term("t1", "work"), term("t2", "work")], None).0;

    let tabs: &Vec<Value> = doc["spaces"][0]["tabs"].as_array().expect("tabs");
    assert_eq!(
        tabs.len(),
        1,
        "the nested terminal already had a tab, so it must not get another: {tabs:?}"
    );
    assert_eq!(
        tabs[0]["root"]["type"],
        json!("column"),
        "the split keeps its shape"
    );
    assert_eq!(
        tabs[0]["root"]["children"][1]["children"][0]["content"]["terminal"],
        json!("t2"),
        "the nested block is left untouched"
    );
}
