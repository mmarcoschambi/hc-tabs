//! Windows reports a `Release` for every key the user presses.
//!
//! The panel path has always dropped them (`keymap::handle_key`), but the drawer
//! (the file tree, its menu, its prompts) did not: one press of `Down` moved the
//! selection twice, and one typed character landed twice in the filter.
//!
//! These tests pin the rule at the drawer's own entry point, so the drawer can
//! never double an action no matter who calls it.

use std::fs;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use hc_tabs::sidebar::{drawer_route, DrawerRoute, FocusTarget, Sidebar};

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Press)
}

fn release(code: KeyCode) -> KeyEvent {
    KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release)
}

fn repeat(code: KeyCode) -> KeyEvent {
    KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat)
}

fn fixture(tag: &str) -> (PathBuf, Sidebar) {
    let dir = std::env::temp_dir().join(format!("hc_drawer_key_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create fixture dir");
    for name in ["alpha.txt", "beta.rs", "gamma.md"] {
        fs::File::create(dir.join(name)).expect("create file");
    }

    let mut sb = Sidebar::new(dir.clone());
    sb.set_open(true);
    sb.focus = FocusTarget::Sidebar;
    (dir, sb)
}

#[test]
fn a_release_does_not_move_the_selection() {
    let (dir, mut sb) = fixture("arrows");
    assert_eq!(sb.selected_idx, 0);

    // One physical press of the down arrow is one move.
    sb.handle_key(press(KeyCode::Down));
    assert_eq!(sb.selected_idx, 1, "a press moves the selection once");

    // Its release is not a second move.
    sb.handle_key(release(KeyCode::Down));
    assert_eq!(
        sb.selected_idx, 1,
        "the release of Down must not move the selection again"
    );

    // Same for the vim keys and for going back up.
    sb.handle_key(press(KeyCode::Char('j')));
    assert_eq!(sb.selected_idx, 2);
    sb.handle_key(release(KeyCode::Char('j')));
    assert_eq!(sb.selected_idx, 2, "the release of j must not move again");

    sb.handle_key(press(KeyCode::Up));
    assert_eq!(sb.selected_idx, 1);
    sb.handle_key(release(KeyCode::Up));
    assert_eq!(sb.selected_idx, 1, "the release of Up must not move again");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_release_does_not_type_into_the_filter() {
    let (dir, mut sb) = fixture("filter");
    sb.handle_key(press(KeyCode::Char('/')));
    assert_eq!(sb.focus, FocusTarget::Prompt(hc_tabs::sidebar::PromptMode::Filter));

    sb.handle_key(press(KeyCode::Char('b')));
    assert_eq!(sb.filter(), "b");

    // Typing "eta" produces three events; the releases carry the same character
    // and used to append a second copy of it.
    for ch in "eta".chars() {
        sb.handle_key(press(KeyCode::Char(ch)));
    }
    assert_eq!(sb.filter(), "beta");

    for ch in "eta".chars() {
        sb.handle_key(release(KeyCode::Char(ch)));
    }
    assert_eq!(
        sb.filter(),
        "beta",
        "the releases of eta must not append anything"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_repeat_still_moves_the_selection() {
    // A held key arrives as Repeat: that is a real keystroke, not a release.
    let (dir, mut sb) = fixture("repeat");
    sb.handle_key(repeat(KeyCode::Down));
    assert_eq!(sb.selected_idx, 1, "a held Down keeps moving the selection");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_drawer_route_ignores_a_release() {
    let ctrl = |code: KeyCode| KeyEvent::new_with_kind(code, KeyModifiers::CONTROL, KeyEventKind::Press);
    let ctrl_release =
        |code: KeyCode| KeyEvent::new_with_kind(code, KeyModifiers::CONTROL, KeyEventKind::Release);

    // Ctrl+B closes the drawer while the tree has the keyboard.
    assert_eq!(drawer_route(&ctrl(KeyCode::Char('b'))), DrawerRoute::Close);
    assert_eq!(
        drawer_route(&ctrl_release(KeyCode::Char('b'))),
        DrawerRoute::Ignore,
        "the release of Ctrl+B must not close the drawer a second time"
    );

    // Ctrl+Tab and PageUp/PageDown switch tabs from inside the drawer.
    assert_eq!(
        drawer_route(&ctrl(KeyCode::Tab)),
        DrawerRoute::SwitchTabs
    );
    assert_eq!(
        drawer_route(&ctrl_release(KeyCode::Tab)),
        DrawerRoute::Ignore
    );

    // Everything else belongs to the tree.
    assert_eq!(drawer_route(&press(KeyCode::Down)), DrawerRoute::Navigate);
    assert_eq!(drawer_route(&release(KeyCode::Down)), DrawerRoute::Ignore);

    // AltGr is reported as CONTROL | ALT on Windows: it types characters and
    // must never be read as a shortcut.
    let altgr = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL | KeyModifiers::ALT);
    assert_eq!(drawer_route(&altgr), DrawerRoute::Navigate);
}
