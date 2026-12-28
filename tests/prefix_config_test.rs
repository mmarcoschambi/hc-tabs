//! The prefix is configurable (`prefix = "ctrl+a" | "ctrl+b" | "ctrl+space"`), and two
//! of the three values did not work.
//!
//! `ctrl+b` was unreachable: the direct shortcuts are checked first, so `Ctrl+B`
//! toggled the sidebar and the prefix never armed. `ctrl+space` was worse: the control
//! byte was computed as `(' ' - 'a') + 1`, which saturates to `1`, so it matched
//! `Ctrl+A` and the real `Ctrl+Space` (`\0`) matched nothing.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hc_tabs::keymap::{Action, KeymapState};

fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

fn ctrl(code: KeyCode) -> KeyEvent {
    key(code, KeyModifiers::CONTROL)
}

#[test]
fn a_ctrl_b_prefix_is_reachable() {
    let mut km = KeymapState::with_prefix(KeyCode::Char('b'), KeyModifiers::CONTROL);

    // The prefix key wins over the shortcut that spells the same thing.
    assert_eq!(km.handle_key(ctrl(KeyCode::Char('b'))), None);
    assert!(
        km.is_prefix_active(),
        "Ctrl+B must arm a configured Ctrl+B prefix, not toggle the sidebar"
    );
    assert_eq!(
        km.handle_key(key(KeyCode::Char('n'), KeyModifiers::NONE)),
        Some(Action::NewTerminal)
    );

    // And prefix twice still sends the literal byte, now for Ctrl+B.
    assert_eq!(km.handle_key(ctrl(KeyCode::Char('b'))), None);
    assert_eq!(
        km.handle_key(ctrl(KeyCode::Char('b'))),
        Some(Action::PassThrough(vec![0x02]))
    );
}

#[test]
fn a_ctrl_space_prefix_matches_space_and_nothing_else() {
    let mut km = KeymapState::with_prefix(KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert_eq!(km.handle_key(ctrl(KeyCode::Char(' '))), None);
    assert!(km.is_prefix_active(), "Ctrl+Space arms the prefix it names");
    assert_eq!(
        km.handle_key(key(KeyCode::Char('c'), KeyModifiers::NONE)),
        Some(Action::NewTerminal)
    );

    // A terminal may report Ctrl+Space as NUL; it must arm, not vanish.
    let mut km = KeymapState::with_prefix(KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert_eq!(km.handle_key(key(KeyCode::Char('\0'), KeyModifiers::NONE)), None);
    assert!(
        km.is_prefix_active(),
        "the NUL byte is Ctrl+Space, not Ctrl+A"
    );

    // Ctrl+A belongs to the pane when the prefix is Ctrl+Space.
    let mut km = KeymapState::with_prefix(KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert_eq!(
        km.handle_key(key(KeyCode::Char('\x01'), KeyModifiers::NONE)),
        Some(Action::PassThrough(vec![0x01]))
    );
    assert!(!km.is_prefix_active());
}

#[test]
fn the_default_prefix_and_the_direct_shortcuts_still_work() {
    // Ctrl+A as the prefix; Ctrl+B belongs to the pane, and the sidebar is
    // opened and closed with the prefix: Ctrl+A then b.
    let mut km = KeymapState::with_prefix(KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(
        km.handle_key(ctrl(KeyCode::Char('b'))),
        Some(Action::PassThrough(vec![0x02])),
        "Ctrl+B must reach the program in the pane, not open the sidebar"
    );
    assert!(!km.is_prefix_active());
    assert_eq!(km.handle_key(ctrl(KeyCode::Char('a'))), None);
    assert!(km.is_prefix_active());
    assert_eq!(
        km.handle_key(key(KeyCode::Char('b'), KeyModifiers::NONE)),
        Some(Action::ToggleSidebar),
        "prefix + b toggles the sidebar"
    );
    assert!(!km.is_prefix_active());
    assert_eq!(km.handle_key(ctrl(KeyCode::Char('a'))), None);
    assert!(km.is_prefix_active());
    assert_eq!(
        km.handle_key(key(KeyCode::Char('c'), KeyModifiers::NONE)),
        Some(Action::NewTerminal)
    );

    // Ctrl+Space is not the default prefix: it belongs to the pane.
    let mut km = KeymapState::with_prefix(KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(
        km.handle_key(ctrl(KeyCode::Char(' '))),
        Some(Action::PassThrough(vec![0x00]))
    );
    assert!(!km.is_prefix_active());
}
