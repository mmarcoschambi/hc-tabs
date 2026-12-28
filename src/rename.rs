//! The inline rename editor, and the drag bookkeeping it shares a home with.
//!
//! `handle_rename_key` used to take the pipe writer and the terminal list, so deciding
//! what `Enter` means and writing the label were the same function: the rule could not
//! be tested without a core to write to. The editor decides now and `main` executes.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use std::collections::HashMap;

use crate::keymap::is_key_press;
use crate::newterm;
use crate::protocol::types::Terminal;
use crate::tabstrip;

/// The tab being renamed and what has been typed into it so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameState {
    pub address: String,
    pub buffer: String,
}

impl RenameState {
    /// Start renaming the tab at `idx`, with the name that tab shows now in the buffer.
    pub fn begin(terminals: &[Terminal], idx: usize) -> Option<Self> {
        let terminal = terminals.get(idx)?;
        let buffer = match terminal.labels.get(tabstrip::NAME_LABEL) {
            Some(name) if !name.is_empty() => name.clone(),
            _ => String::new(),
        };
        Some(Self {
            address: terminal.address.clone(),
            buffer,
        })
    }
}

/// A tab being dragged along the strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragState {
    pub current_idx: usize,
    pub start_col: u16,
    pub moved: bool,
}

/// What a key means to the open editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameOutcome {
    /// Not a keystroke: a release.
    Ignored,
    /// The editor is still open, and the key may have changed the buffer.
    Updated,
    /// Accepted: write this label for this terminal. An empty name removes the label,
    /// so the tab falls back to its own title instead of showing nothing.
    Commit { address: String, name: String },
    /// Cancelled: the label is left exactly as it was.
    Cancel,
}

/// What a keystroke did to an open editor, before the caller gives it a meaning.
enum Edit {
    Ignored,
    Updated,
    Accepted,
    Cancelled,
}

/// One editor's buffer, edited the one way both editors edit.
///
/// `limit` and `only` are the field's own rule: a label is free text, while a tab
/// name has to be one the core keeps (there is no rename, so what the card shows
/// is exactly what the terminal will answer to).
fn edit(buffer: &mut String, key: KeyEvent, limit: Option<usize>, only: fn(char) -> bool) -> Edit {
    if !is_key_press(&key) {
        return Edit::Ignored;
    }

    match key.code {
        KeyCode::Enter => return Edit::Accepted,
        KeyCode::Esc => return Edit::Cancelled,
        KeyCode::Backspace => {
            // One character, not one byte: `pop` is what a person expects on "ñ".
            buffer.pop();
        }
        KeyCode::Char(c) => {
            // On Windows AltGr arrives as CONTROL | ALT, and on a Spanish keyboard it
            // types `@`, `\` and `#`: rejecting every control combination made those
            // characters impossible to put in a name. A real Ctrl chord is still not
            // text, which is what this excludes.
            let is_altgr = key
                .modifiers
                .contains(KeyModifiers::CONTROL | KeyModifiers::ALT);
            let is_chord = !is_altgr
                && key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            let fits = limit.is_none_or(|max| buffer.len() < max);
            if !is_chord && fits && only(c) {
                buffer.push(c);
            }
        }
        _ => {}
    }

    Edit::Updated
}

pub fn handle_key(state: &mut RenameState, key: KeyEvent) -> RenameOutcome {
    match edit(&mut state.buffer, key, None, |_| true) {
        Edit::Ignored => RenameOutcome::Ignored,
        Edit::Updated => RenameOutcome::Updated,
        Edit::Accepted => RenameOutcome::Commit {
            address: state.address.clone(),
            name: state.buffer.trim().to_string(),
        },
        Edit::Cancelled => RenameOutcome::Cancel,
    }
}

/// Append pasted text to a buffer, under the field's own rule.
///
/// A paste is text, not keystrokes: it never reaches `edit`'s match on key codes.
/// Every character still goes through `only` and `limit`, so a paste can never
/// put into the buffer something typing could not have. Returns whether the
/// buffer changed.
fn paste(buffer: &mut String, text: &str, limit: Option<usize>, only: fn(char) -> bool) -> bool {
    let before = buffer.len();
    for c in text.chars() {
        let fits = limit.is_none_or(|max| buffer.len() < max);
        if fits && only(c) {
            buffer.push(c);
        }
    }
    buffer.len() != before
}

/// What a paste means to the open rename editor: a label is free text, so all of it
/// lands and the editor stays open for `Enter`.
///
/// Control characters are the one thing a label is not. The card writes the buffer
/// into the tab bar as it stands, so a pasted newline, tab or escape would move the
/// cursor and repaint the rest of the row in the bar's own colours — the label is
/// text, not a terminal stream.
pub fn handle_paste(state: &mut RenameState, text: &str) -> RenameOutcome {
    match paste(&mut state.buffer, text, None, |c| !c.is_control()) {
        true => RenameOutcome::Updated,
        false => RenameOutcome::Ignored,
    }
}

/// The label this editor will commit, which is what `(taken)` has to judge.
///
/// `Enter` trims, so the card reads the same text the commit sends. Judging the raw
/// buffer said `work ` was free while `Enter` would have sent `work` and been
/// refused: the card offered a name the core would not take.
pub fn label_to_commit(state: &RenameState) -> &str {
    state.buffer.trim()
}

/// The editor that asks for the name of a tab about to be created.
///
/// A name cannot be changed after the terminal exists (the core has no
/// `terminal.rename`), so this is the only moment the strip can give a tab the
/// name `hc` will answer to. The buffer only ever holds what can be a name: the
/// card shows exactly what the terminal will be called, with nothing rewritten
/// on commit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewTabState {
    pub buffer: String,
}

/// What a key means to the create editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewTabOutcome {
    Ignored,
    Updated,
    /// Accepted: create the tab with this name; an empty one creates it unnamed.
    Commit(String),
    Cancel,
}

/// What Enter in the create editor means, once the names the core holds are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewTabCommit {
    /// The name belongs to a live terminal: nothing is created and the editor stays
    /// open, because the core would refuse the run and the tab would never appear.
    Refused,
    /// Create the tab with this name; `None` is the unnamed shell the strip had.
    Create(Option<String>),
}

/// The commit the create editor asks for, decided from what the core holds.
///
/// `core` is every live name of the core, not only this window's space. It is
/// `None` while the answer is still on its way, and then the terminals at hand are
/// all that can be checked: the editor opens empty, so nothing is committed on that
/// alone.
pub fn commit_new_tab(
    buffer: &str,
    terminals: &[Terminal],
    core: Option<&HashMap<String, String>>,
) -> NewTabCommit {
    if tabstrip::name_is_taken(terminals, core, None, buffer) {
        return NewTabCommit::Refused;
    }
    match buffer.is_empty() {
        true => NewTabCommit::Create(None),
        false => NewTabCommit::Create(Some(buffer.to_string())),
    }
}

pub fn handle_new_key(state: &mut NewTabState, key: KeyEvent) -> NewTabOutcome {
    match edit(&mut state.buffer, key, Some(newterm::NAME_MAX), newterm::is_name_char) {
        Edit::Ignored => NewTabOutcome::Ignored,
        Edit::Updated => NewTabOutcome::Updated,
        Edit::Accepted => NewTabOutcome::Commit(state.buffer.clone()),
        Edit::Cancelled => NewTabOutcome::Cancel,
    }
}

/// What a paste means to the create editor: the same alphabet and the same cap a
/// typed name has, so a pasted path or a capital never becomes a name the core
/// would refuse.
pub fn handle_new_paste(state: &mut NewTabState, text: &str) -> NewTabOutcome {
    match paste(&mut state.buffer, text, Some(newterm::NAME_MAX), newterm::is_name_char) {
        true => NewTabOutcome::Updated,
        false => NewTabOutcome::Ignored,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;
    use serde_json::json;

    fn editor(buffer: &str) -> RenameState {
        RenameState {
            address: "t1".to_string(),
            buffer: buffer.to_string(),
        }
    }

    fn typing(text: &str) -> Vec<KeyEvent> {
        text.chars()
            .map(|c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
            .collect()
    }

    fn term(address: &str, name: Option<&str>) -> Terminal {
        let labels = match name {
            Some(name) => json!({ "herdr.tab": name }),
            None => json!({}),
        };
        serde_json::from_value(json!({
            "address": address, "title": "pi", "state": "live",
            "labels": labels, "cwd": "C:/dev/work",
        }))
        .expect("terminal json")
    }

    #[test]
    fn a_release_is_not_a_keystroke() {
        let mut state = editor("pi");
        let release =
            KeyEvent::new_with_kind(KeyCode::Char('x'), KeyModifiers::NONE, KeyEventKind::Release);

        assert_eq!(handle_key(&mut state, release), RenameOutcome::Ignored);
        assert_eq!(state.buffer, "pi", "a release changes nothing");
    }

    #[test]
    fn typing_and_backspacing_count_characters() {
        let mut state = editor("");
        for key in typing("añ") {
            assert_eq!(handle_key(&mut state, key), RenameOutcome::Updated);
        }
        assert_eq!(state.buffer, "añ");

        // One backspace removes one character, not one byte of it.
        let backspace = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(handle_key(&mut state, backspace), RenameOutcome::Updated);
        assert_eq!(state.buffer, "a");

        for key in typing("🐙") {
            handle_key(&mut state, key);
        }
        assert_eq!(state.buffer, "a🐙");
        handle_key(&mut state, backspace);
        assert_eq!(state.buffer, "a", "an emoji is one character too");
    }

    #[test]
    fn enter_commits_the_trimmed_name_and_an_empty_one_clears_it() {
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        let mut state = editor("  work  ");
        assert_eq!(
            handle_key(&mut state, enter),
            RenameOutcome::Commit {
                address: "t1".to_string(),
                name: "work".to_string(),
            }
        );

        let mut state = editor("   ");
        assert_eq!(
            handle_key(&mut state, enter),
            RenameOutcome::Commit {
                address: "t1".to_string(),
                name: String::new(),
            },
            "an empty name removes the label"
        );
    }

    #[test]
    fn escape_cancels_without_rewriting_the_label() {
        let mut state = editor("half-typed");
        assert_eq!(
            handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            RenameOutcome::Cancel
        );
        assert_eq!(state.buffer, "half-typed");
    }

    #[test]
    fn altgr_types_the_characters_it_stands_for() {
        let mut state = editor("mail");
        // AltGr+2 on a Spanish keyboard: the layout already resolved the glyph.
        let altgr_at = KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert_eq!(handle_key(&mut state, altgr_at), RenameOutcome::Updated);
        assert_eq!(state.buffer, "mail@", "AltGr is typing, not a chord");

        let mut state = editor("");
        let altgr_backslash = KeyEvent::new(
            KeyCode::Char('\\'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        handle_key(&mut state, altgr_backslash);
        assert_eq!(state.buffer, "\\");
    }

    #[test]
    fn a_control_combination_is_not_text() {
        let mut state = editor("");
        assert_eq!(
            handle_key(
                &mut state,
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)
            ),
            RenameOutcome::Updated
        );
        assert_eq!(state.buffer, "", "Ctrl+A is not an 'a' in the name");
    }

    #[test]
    fn the_editor_starts_from_the_name_the_tab_shows() {
        let terminals = vec![term("t1", Some("work")), term("t2", None)];

        assert_eq!(
            RenameState::begin(&terminals, 0).map(|state| state.buffer),
            Some("work".to_string())
        );
        assert_eq!(
            RenameState::begin(&terminals, 1).map(|state| state.buffer),
            Some(String::new()),
            "a tab with no name starts empty"
        );
        assert_eq!(RenameState::begin(&terminals, 2), None, "there is no third tab");
    }

    fn pressed(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    /// The create editor holds only what can be a core name: what the card shows
    /// is exactly what `hc send` will answer to, with nothing rewritten on commit.
    #[test]
    fn a_new_tab_name_takes_only_the_characters_a_name_can_have() {
        let mut state = NewTabState::default();
        for c in "demo_W.2".chars() {
            handle_new_key(&mut state, pressed(c));
        }

        assert_eq!(state.buffer, "demo_2", "a dot or a capital is not a name");
    }

    #[test]
    fn a_new_tab_name_stops_where_the_core_stops() {
        let mut state = NewTabState::default();
        for _ in 0..40 {
            handle_new_key(&mut state, pressed('a'));
        }

        assert_eq!(state.buffer.len(), 32, "the core takes 1-32 characters");
    }

    #[test]
    fn enter_creates_with_the_typed_name_and_esc_creates_nothing() {
        let mut state = NewTabState::default();
        for c in "demo-w".chars() {
            handle_new_key(&mut state, pressed(c));
        }

        assert_eq!(
            handle_new_key(&mut state, enter()),
            NewTabOutcome::Commit("demo-w".to_string())
        );
        assert_eq!(
            handle_new_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            NewTabOutcome::Cancel
        );

        // Enter on an empty buffer is the unnamed shell the strip always made.
        let mut empty = NewTabState::default();
        assert_eq!(
            handle_new_key(&mut empty, enter()),
            NewTabOutcome::Commit(String::new())
        );
    }

    #[test]
    fn a_release_is_not_a_keystroke_in_the_create_editor() {
        let mut state = NewTabState::default();
        let release =
            KeyEvent::new_with_kind(KeyCode::Char('x'), KeyModifiers::NONE, KeyEventKind::Release);

        assert_eq!(handle_new_key(&mut state, release), NewTabOutcome::Ignored);
        assert!(state.buffer.is_empty(), "a release types nothing");
    }

    /// A label is free text: the rename editor keeps taking spaces and capitals.
    #[test]
    fn a_rename_still_takes_spaces_and_upper_case() {
        let mut state = editor("");
        for key in typing("Deploy Staging") {
            handle_key(&mut state, key);
        }

        assert_eq!(
            handle_key(&mut state, enter()),
            RenameOutcome::Commit {
                address: "t1".to_string(),
                name: "Deploy Staging".to_string(),
            }
        );
    }

    fn with_name(address: &str, name: &str) -> Terminal {
        serde_json::from_value(json!({
            "address": address, "title": "pi", "state": "live", "name": name, "labels": {},
        }))
        .expect("terminal json")
    }

    /// The commit is what makes the name real, so a name a live terminal holds is
    /// refused here and the editor stays open. A name is unique across the whole
    /// core: the tab holding it can live in a space this window does not show.
    #[test]
    fn a_new_tab_is_created_with_the_name_or_refused_while_one_is_held() {
        let visible = vec![with_name("t1", "demo-w")];
        let mut core: HashMap<String, String> = HashMap::new();
        core.insert("demo-w".to_string(), "t1".to_string());
        core.insert("elsewhere".to_string(), "t9".to_string());

        assert_eq!(
            commit_new_tab("demo-w", &visible, Some(&core)),
            NewTabCommit::Refused
        );
        assert_eq!(
            commit_new_tab("elsewhere", &visible, Some(&core)),
            NewTabCommit::Refused,
            "a name held in another space is refused too"
        );
        assert_eq!(
            commit_new_tab("demo-lead", &visible, Some(&core)),
            NewTabCommit::Create(Some("demo-lead".to_string()))
        );
        assert_eq!(
            commit_new_tab("", &visible, Some(&core)),
            NewTabCommit::Create(None),
            "Enter on an empty buffer is the unnamed shell"
        );
    }

    /// Until the core's answer arrives only the tabs at hand can be checked, and
    /// the editor is empty then.
    #[test]
    fn without_the_core_list_only_the_tabs_at_hand_are_checked() {
        let visible = vec![with_name("t1", "demo-w")];

        assert_eq!(
            commit_new_tab("demo-w", &visible, None),
            NewTabCommit::Refused
        );
        assert_eq!(
            commit_new_tab("elsewhere", &visible, None),
            NewTabCommit::Create(Some("elsewhere".to_string()))
        );
    }

    /// A paste into the create editor goes through the same alphabet and the same
    /// cap as typing: a pasted path, a capital or a 40-character word cannot
    /// become a name the core refuses without ever having been offered.
    #[test]
    fn a_paste_into_the_create_editor_obeys_the_name_rule() {
        let mut state = NewTabState::default();

        assert_eq!(
            handle_new_paste(&mut state, "C:\\dev\\Demo W"),
            NewTabOutcome::Updated
        );
        assert_eq!(
            state.buffer, "devemo",
            "every character a name cannot hold is dropped, the rest is kept in order"
        );

        let mut state = NewTabState::default();
        handle_new_paste(&mut state, &"a".repeat(40));
        assert_eq!(
            state.buffer,
            "a".repeat(newterm::NAME_MAX),
            "a paste stops at the cap instead of overflowing it"
        );

        // Nothing usable in the paste: the editor is left exactly as it was.
        let mut state = NewTabState {
            buffer: "demo-w".to_string(),
        };
        assert_eq!(
            handle_new_paste(&mut state, " ()"),
            NewTabOutcome::Ignored
        );
        assert_eq!(state.buffer, "demo-w");
    }

    /// A label is free text, so a paste lands whole — spaces, capitals and all —
    /// and the editor stays open for `Enter` to commit it.
    #[test]
    fn a_paste_into_the_rename_editor_is_free_text() {
        let mut state = editor("pre-");

        assert_eq!(handle_paste(&mut state, "Deploy Staging"), RenameOutcome::Updated);
        assert_eq!(state.buffer, "pre-Deploy Staging");
        assert_eq!(
            handle_key(&mut state, enter()),
            RenameOutcome::Commit {
                address: "t1".to_string(),
                name: "pre-Deploy Staging".to_string(),
            }
        );
    }

    /// A pasted newline, tab or escape would move the cursor and repaint the rest of
    /// the tab bar's first row in its own colours: the card writes the buffer
    /// verbatim, so a label may not carry a control character at all.
    #[test]
    fn a_paste_never_puts_a_control_character_in_a_label() {
        let mut state = editor("");

        assert_eq!(
            handle_paste(&mut state, "deploy\nstaging\t\x1b[2J\x1b[31mred\x07"),
            RenameOutcome::Updated
        );
        assert_eq!(
            state.buffer, "deploystaging[2J[31mred",
            "only the text of the paste lands: no newline, tab, escape or bell"
        );
        assert!(
            !state.buffer.chars().any(char::is_control),
            "the buffer a card draws holds no control character"
        );

        // A paste of nothing but control characters changes nothing.
        let mut state = editor("demo-w");
        assert_eq!(handle_paste(&mut state, "\r\n\t\x1b"), RenameOutcome::Ignored);
        assert_eq!(state.buffer, "demo-w");
    }
}
