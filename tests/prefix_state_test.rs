//! A keystroke consumed by a shortcut must never leave the prefix armed.
//!
//! The direct shortcuts (`Ctrl+Tab`, `Ctrl+1`, `Ctrl+V`, `Ctrl+Shift+W`) are
//! checked before the prefix branch and returned early without clearing
//! `prefix_active`. One `Ctrl+A` followed by any of them left the prefix armed,
//! so the next thing typed into the pane was read as a prefix command: `n`
//! opened a tab instead of typing an `n`.
//!
//! While the prefix is armed the next key belongs to the prefix table, which is
//! what tmux and screen do and what keeps the state honest. These tests pin the
//! invariant, not the plumbing: whatever a key does, the prefix is disarmed
//! afterwards.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hc_tabs::keymap::{Action, KeymapState};

fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

fn ctrl(code: KeyCode) -> KeyEvent {
    key(code, KeyModifiers::CONTROL)
}

/// Arm the prefix without assuming which key it is configured to be: the keymap
/// reads `prefix` from `config.toml`, and a test that hardcoded `Ctrl+A` would
/// fail on a machine that prefers `Ctrl+B` or `Ctrl+Space`.
fn arm(km: &mut KeymapState) {
    for candidate in [KeyCode::Char('a'), KeyCode::Char('b'), KeyCode::Char(' ')] {
        km.handle_key(ctrl(candidate));
        if km.is_prefix_active() {
            return;
        }
    }
    panic!("none of the prefix candidates armed the prefix");
}

#[test]
fn a_shortcut_taken_while_the_prefix_is_armed_does_not_leave_it_armed() {
    let mut km = KeymapState::new();

    arm(&mut km);
    // A direct shortcut the prefix table cannot spell the same way.
    km.handle_key(ctrl(KeyCode::Tab));
    assert!(
        !km.is_prefix_active(),
        "a consumed shortcut must disarm the prefix, not leave it pending"
    );

    // The tell-tale: a plain `n` right after it. With the prefix still armed
    // this opened a tab; it has to be typed into the pane.
    assert_eq!(
        km.handle_key(key(KeyCode::Char('n'), KeyModifiers::NONE)),
        Some(Action::PassThrough(b"n".to_vec())),
        "the key after a shortcut belongs to the pane"
    );
}

#[test]
fn a_shortcut_the_prefix_table_also_knows_still_acts() {
    let mut km = KeymapState::new();

    arm(&mut km);
    // `Ctrl+1` is a direct shortcut and also `prefix 1`: either way it selects
    // the first tab, and it must keep doing so.
    assert_eq!(
        km.handle_key(ctrl(KeyCode::Char('1'))),
        Some(Action::SelectTab(0)),
        "a prefixed digit still selects a tab"
    );
    assert!(!km.is_prefix_active());
}

#[test]
fn direct_shortcuts_work_without_a_prefix() {
    let mut km = KeymapState::new();

    assert_eq!(
        km.handle_key(ctrl(KeyCode::Tab)),
        Some(Action::NextTab),
        "Ctrl+Tab switches tabs without the prefix"
    );
    assert_eq!(
        km.handle_key(ctrl(KeyCode::Char('w'))),
        Some(Action::PassThrough(vec![0x17])),
        "Ctrl+W alone belongs to the pane"
    );
    assert_eq!(
        km.handle_key(key(
            KeyCode::Char('w'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )),
        Some(Action::CloseActiveTerminal)
    );
    assert!(!km.is_prefix_active());
}

#[test]
fn the_prefix_table_still_works_after_arming() {
    let mut km = KeymapState::new();

    arm(&mut km);
    assert_eq!(
        km.handle_key(key(KeyCode::Char('c'), KeyModifiers::NONE)),
        Some(Action::NewTerminal),
        "prefix + c still opens a tab"
    );
    assert!(!km.is_prefix_active());
}
