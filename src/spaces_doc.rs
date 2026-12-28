//! Projecting the tabs this client manages into the `herdr-app` document.
//!
//! The herdr app does not read terminals or labels: it reads one document of the
//! core (`herdr-app`) that holds its spaces, tabs and layouts, and it writes that
//! same document when the user creates or moves something from the app. hc-tabs
//! has to publish its own view there, or the app shows a snapshot that ages from
//! the last time an external script ran.
//!
//! Two clients editing one document means the projection must be **incremental**,
//! never a replacement: keep every tab and grouping that already exists, rename a
//! tab that holds a single terminal when its `herdr.tab` changed, drop the tabs
//! whose terminals are gone, and append a tab for a terminal the document does
//! not know yet. The document is the app's model; this only reconciles it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::protocol::types::Terminal;

/// The core document the herdr app reads and writes.
pub const DOC_NAME: &str = "herdr-app";

/// A space being renamed: every terminal labelled `from` becomes `to`, and the
/// document's entry has to follow them.
///
/// The core has no space at all — a space is a label on each terminal plus an entry
/// in this document — so a rename is a rewrite of the labels and a reconciliation of
/// the document. Passed to [`merge`] it makes the entry keep its id, its folder and
/// its layouts instead of being deleted as "gone" and rebuilt from a cwd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

/// Why a rename was not done. Every one of them is decided before anything is
/// written, because half a rename is a space split in two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameError {
    /// An empty name would leave those terminals in no space at all.
    Empty,
    /// Renaming a space to itself is not an edit.
    Unchanged,
    /// Another space already answers to that name, in the document or in the labels.
    Taken(String),
    /// Nothing carries the old name, so there is no space to rename.
    Missing(String),
}

impl RenameError {
    /// What to print: one line, naming the space it is about.
    pub fn message(&self) -> String {
        match self {
            Self::Empty => "the new space name is empty".to_string(),
            Self::Unchanged => "the new space name is the one it already has".to_string(),
            Self::Taken(name) => format!("another space is already named `{name}`"),
            Self::Missing(name) => format!("no space named `{name}`"),
        }
    }
}

/// Whether renaming `rename.from` to `rename.to` is allowed right now.
///
/// It takes the terminals **before** their labels are rewritten: the collision it
/// looks for is the other space that already carries the new name, and after the
/// rewrite every moved terminal carries it too.
pub fn rename_conflict(
    current: &Value,
    terminals: &[Terminal],
    rename: &Rename,
) -> Option<RenameError> {
    let from = rename.from.trim();
    let to = rename.to.trim();
    if to.is_empty() {
        return Some(RenameError::Empty);
    }
    if to == from {
        return Some(RenameError::Unchanged);
    }
    if doc_has_name(current, to)
        || terminals
            .iter()
            .any(|term| space_name(term).as_deref() == Some(to))
    {
        return Some(RenameError::Taken(to.to_string()));
    }
    if !terminals
        .iter()
        .any(|term| space_name(term).as_deref() == Some(from))
    {
        return Some(RenameError::Missing(from.to_string()));
    }
    None
}

/// Whether the document already holds a space by that name.
fn doc_has_name(doc: &Value, name: &str) -> bool {
    doc.get("spaces")
        .and_then(Value::as_array)
        .map(|spaces| {
            spaces
                .iter()
                .any(|space| space.get("name").and_then(Value::as_str) == Some(name))
        })
        .unwrap_or(false)
}

/// A 32-hex id, the shape the app writes. Derived from the clock plus a counter so
/// two ids created in the same instant still differ.
fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}{count:016x}")
}

/// Where a tab goes: `herdr.order` first, then the tabs that never got one.
fn tab_order(term: &Terminal) -> (u8, u64) {
    match term
        .labels
        .get("herdr.order")
        .and_then(|value| value.parse::<u64>().ok())
    {
        Some(order) => (0, order),
        None => (1, u64::MAX),
    }
}

/// The name the app shows: the rename, then the terminal's own name, then its
/// address.
fn tab_name(term: &Terminal) -> String {
    term.labels
        .get("herdr.tab")
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| term.name.clone().filter(|name| !name.is_empty()))
        .unwrap_or_else(|| term.address.clone())
}

fn block(address: &str) -> Value {
    json!({"id": new_id(), "type": "block", "content": {"terminal": address}})
}

fn new_tab(name: &str, addresses: &[String]) -> Value {
    let id = new_id();
    let children: Vec<Value> = addresses.iter().map(|addr| block(addr)).collect();
    json!({"id": id, "name": name, "root": {"id": id, "type": "row", "children": children}})
}

/// Terminals a tab shows, in document order.
fn tab_terminals(tab: &Value) -> Vec<String> {
    let mut found = Vec::new();
    if let Some(root) = tab.get("root") {
        collect_terminals(root, &mut found);
    }
    found
}

/// Every terminal under a layout node, however deep the split is.
///
/// Reading only the direct children made the terminals of a nested split invisible,
/// so they were rebuilt as brand-new tabs next to the one that already showed them.
fn collect_terminals(node: &Value, found: &mut Vec<String>) {
    if let Some(address) = node
        .get("content")
        .and_then(|content| content.get("terminal"))
        .and_then(Value::as_str)
    {
        found.push(address.to_string());
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_terminals(child, found);
        }
    }
}

/// Whether this layout node is one row whose children are all terminal blocks,
/// which is the shape this client writes and can therefore rebuild.
fn is_flat_row(root: &Value) -> bool {
    root.get("type").and_then(Value::as_str) == Some("row")
        && root
            .get("children")
            .and_then(Value::as_array)
            .map(|children| {
                !children.is_empty()
                    && children
                        .iter()
                        .all(|child| child.get("content").and_then(|c| c.get("terminal")).is_some())
            })
            .unwrap_or(false)
}

fn space_name(term: &Terminal) -> Option<String> {
    term.labels
        .get("herdr.space")
        .map(|space| space.trim())
        .filter(|space| !space.is_empty())
        .map(str::to_string)
}

/// Reconcile the document with the terminals this client knows.
///
/// `current` is the document as the core has it right now; the result is the same
/// document with this client's tabs folded in. Terminals outside a space are left
/// out, because the app has nowhere to show them.
///
/// `rename` is the space edit in flight, if any: the entry `from` follows its
/// terminals to `to` keeping everything else it had. A target the document already
/// names is refused with the document untouched, because folding the two would lose
/// the id and the folder of both.
///
/// This checks the document, not the labels: by the time it runs every terminal being
/// moved already carries `to`, so a label that looks taken is the rename itself. The
/// labels half of the rule belongs to [`rename_conflict`], which runs before the
/// rewrite, and a collision found only now is the caller's to undo.
pub fn merge(
    current: &Value,
    terminals: &[Terminal],
    rename: Option<&Rename>,
) -> (Value, Option<RenameError>) {
    let rename = rename.filter(|rename| rename.from.trim() != rename.to.trim());
    if let Some(rename) = rename {
        if doc_has_name(current, rename.to.trim()) {
            return (
                current.clone(),
                Some(RenameError::Taken(rename.to.trim().to_string())),
            );
        }
    }

    let mut by_space: HashMap<String, Vec<&Terminal>> = HashMap::new();
    for term in terminals {
        if let Some(space) = space_name(term) {
            by_space.entry(space).or_default().push(term);
        }
    }
    for terms in by_space.values_mut() {
        terms.sort_by_key(|term| tab_order(term));
    }

    let mut spaces: Vec<Value> = Vec::new();

    // Spaces the document already has keep their id, folder and order.
    for old in current
        .get("spaces")
        .and_then(|spaces| spaces.as_array())
        .cloned()
        .unwrap_or_default()
    {
        let name = old.get("name").and_then(Value::as_str).unwrap_or("");
        // The name this entry answers to now: after a rename the terminals already
        // carry the new one, and this entry has to follow them instead of being
        // dropped as "gone" and rebuilt with a fresh id and a cwd for a folder.
        let space_name_now = match rename {
            Some(rename) if rename.from.trim() == name => rename.to.trim(),
            _ => name,
        };
        let Some(terms) = by_space.remove(space_name_now) else {
            // No terminal left in it: the space is gone, not empty.
            continue;
        };

        let mut represented: HashSet<String> = HashSet::new();
        let mut tabs: Vec<Value> = Vec::new();

        for tab in old
            .get("tabs")
            .and_then(|tabs| tabs.as_array())
            .cloned()
            .unwrap_or_default()
        {
            let kept: Vec<String> = tab_terminals(&tab)
                .into_iter()
                .filter(|address| terms.iter().any(|term| &term.address == address))
                .collect();
            if kept.is_empty() {
                continue;
            }
            for address in &kept {
                represented.insert(address.clone());
            }

            // A layout the app split keeps its shape: rebuilding it as a single row
            // of terminals flattened the split and dropped the nested ones.
            if !is_flat_row(tab.get("root").unwrap_or(&Value::Null)) {
                tabs.push(tab.clone());
                continue;
            }

            // A tab with one terminal follows that terminal's name, so a rename
            // made here lands in the app; a grouping keeps the name the app gave
            // it.
            let name_now = if kept.len() == 1 {
                terms
                    .iter()
                    .find(|term| term.address == kept[0])
                    .map(|term| tab_name(term))
                    .unwrap_or_else(|| tab_name_of(&tab))
            } else {
                tab_name_of(&tab)
            };

            let id = tab.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            // Reuse the block each terminal already had: regenerating ids made the
            // document look changed on every run, which turned "publish only when
            // something differs" into "publish on every event".
            let mut existing: HashMap<String, Value> = HashMap::new();
            if let Some(children) = tab
                .get("root")
                .and_then(|root| root.get("children"))
                .and_then(Value::as_array)
            {
                for child in children {
                    if let Some(address) = child
                        .get("content")
                        .and_then(|content| content.get("terminal"))
                        .and_then(Value::as_str)
                    {
                        existing.insert(address.to_string(), child.clone());
                    }
                }
            }
            let children: Vec<Value> = kept
                .iter()
                .map(|addr| existing.get(addr).cloned().unwrap_or_else(|| block(addr)))
                .collect();
            tabs.push(json!({"id": id, "name": name_now, "root": {"id": id, "type": "row", "children": children}}));
        }

        // Terminals of this space the document did not know about.
        for term in &terms {
            if represented.contains(&term.address) {
                continue;
            }
            tabs.push(new_tab(&tab_name(term), std::slice::from_ref(&term.address)));
        }

        let mut space = old.clone();
        if space_name_now != name {
            space["name"] = Value::String(space_name_now.to_string());
        }
        space["tabs"] = Value::Array(tabs);
        spaces.push(space);
    }

    // Spaces only these terminals know about.
    let mut unknown: Vec<String> = by_space.keys().cloned().collect();
    unknown.sort();
    for name in unknown {
        let terms = by_space.remove(&name).unwrap_or_default();
        let tabs: Vec<Value> = terms
            .iter()
            .map(|term| new_tab(&tab_name(term), std::slice::from_ref(&term.address)))
            .collect();
        let folder = terms
            .first()
            .and_then(|term| term.current_working_dir())
            .unwrap_or("")
            .to_string();
        spaces.push(json!({"id": new_id(), "name": name, "folder": folder, "tabs": tabs}));
    }

    // The document belongs to the app. Anything at the top level this client does
    // not own — a version, a theme, whatever the app adds next — has to survive
    // the merge; rebuilding the object from `spaces` alone deleted it.
    let mut doc = current.clone();
    if !doc.is_object() {
        doc = json!({});
    }
    doc["spaces"] = Value::Array(spaces);
    (doc, None)
}

fn tab_name_of(tab: &Value) -> String {
    tab.get("name").and_then(Value::as_str).unwrap_or("").to_string()
}
