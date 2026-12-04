//! The sidebar caches its flattened tree.
//!
//! `flattened()` used to rebuild the list from scratch on every read, which was
//! once per rendered frame. It is now derived state rebuilt by every mutation of
//! the tree or the filter, so these tests pin that the cache never goes stale:
//! a filter typed into the prompt, a directory expanded or collapsed, and a new
//! root all have to show up immediately.

use std::fs;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hc_tabs::sidebar::{FocusTarget, Sidebar};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn names(sb: &Sidebar) -> Vec<String> {
    sb.flattened().iter().map(|i| i.name.clone()).collect()
}

/// A closed sidebar reads nothing, so the fixture is only visible once it is
/// opened: that is also the moment the first flat list is built.
fn fixture(tag: &str) -> (PathBuf, Sidebar) {
    let dir = std::env::temp_dir().join(format!("hc_flat_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("subfolder")).expect("create fixture dir");
    fs::File::create(dir.join("alpha.txt")).expect("create file");
    fs::File::create(dir.join("beta.rs")).expect("create file");
    fs::File::create(dir.join("subfolder").join("gamma.md")).expect("create file");

    let mut sb = Sidebar::new(dir.clone());
    sb.set_open(true);
    // `set_open` only shows the panel; focusing it is a separate step, and only
    // a focused sidebar routes keys to the tree.
    sb.focus = FocusTarget::Sidebar;
    (dir, sb)
}

#[test]
fn a_typed_filter_is_visible_immediately() {
    let (dir, mut sb) = fixture("filter");
    assert_eq!(names(&sb), vec!["subfolder", "alpha.txt", "beta.rs"]);

    // '/' opens the filter prompt; every character edits the filter live.
    sb.handle_key(key(KeyCode::Char('/')));
    for ch in "beta".chars() {
        sb.handle_key(key(KeyCode::Char(ch)));
    }

    assert_eq!(
        names(&sb),
        vec!["beta.rs"],
        "the cached list must follow the filter as it is typed"
    );

    // Esc leaves the prompt and drops the filter again.
    sb.handle_key(key(KeyCode::Esc));
    assert_eq!(names(&sb), vec!["subfolder", "alpha.txt", "beta.rs"]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn expanding_and_collapsing_a_directory_updates_the_list() {
    let (dir, mut sb) = fixture("expand");
    // Directories sort first, so the selected row is `subfolder`.
    assert_eq!(sb.flattened()[0].name, "subfolder");

    sb.handle_key(key(KeyCode::Char('l')));
    assert_eq!(
        names(&sb),
        vec!["subfolder", "gamma.md", "alpha.txt", "beta.rs"],
        "expanding must show the children without a manual refresh"
    );

    sb.handle_key(key(KeyCode::Char('h')));
    assert_eq!(
        names(&sb),
        vec!["subfolder", "alpha.txt", "beta.rs"],
        "collapsing must hide the children again"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_new_root_is_reflected_once_it_is_set() {
    let (first, mut sb) = fixture("root_a");
    let second = std::env::temp_dir().join(format!("hc_flat_root_b_{}", std::process::id()));
    let _ = fs::remove_dir_all(&second);
    fs::create_dir_all(&second).expect("create second root");
    fs::File::create(second.join("only.txt")).expect("create file");

    sb.set_root(second.clone());
    assert_eq!(
        names(&sb),
        vec!["only.txt"],
        "the list must follow the root the sidebar now shows"
    );

    let _ = fs::remove_dir_all(&first);
    let _ = fs::remove_dir_all(&second);
}
