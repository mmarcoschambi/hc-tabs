use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SelectTab(usize),
    NextTab,
    PrevTab,
    NewTerminal,
    /// A throwaway terminal window on the active tab's directory: no tab, no
    /// name, nothing the core has to keep alive.
    NewQuickTerminal,
    /// Answer "yes" to the confirmation an agent is blocked on.
    AcceptPrompt,
    /// Answer "no" to it.
    RejectPrompt,
    RenameActiveTab,
    CloseActiveTerminal,
    DetachClient,
    ToggleSidebar,
    FocusSidebar,
    FocusTerminal,
    ScrollUp(usize),
    ScrollDown(usize),
    Paste,
    ForceRedraw,
    PassThrough(Vec<u8>),
}

/// Whether this event is a keystroke at all.
///
/// Windows reports a `Release` for every key it reports a `Press` for. Every
/// place that reads a raw key event has to agree on this one rule: acting on
/// both runs the action twice, which is what made the drawer move two rows per
/// arrow and type every character twice.
pub fn is_key_press(event: &KeyEvent) -> bool {
    event.kind != KeyEventKind::Release
}

pub struct KeymapState {
    prefix_active: bool,
    prefix_code: KeyCode,
    prefix_mods: KeyModifiers,
}

impl Default for KeymapState {
    fn default() -> Self {
        Self::new()
    }
}

fn load_configured_prefix() -> (KeyCode, KeyModifiers) {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let path = std::path::PathBuf::from(appdata).join("herdr").join("config.toml");
        if let Ok(content) = std::fs::read_to_string(path) {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("prefix") && trimmed.contains('=') {
                    if let Some(val) = trimmed.split('=').nth(1) {
                        let clean = val.trim().trim_matches('"').trim_matches('\'').to_lowercase();
                        if clean == "ctrl+a" || clean == "ctrl-a" {
                            return (KeyCode::Char('a'), KeyModifiers::CONTROL);
                        } else if clean == "ctrl+b" || clean == "ctrl-b" {
                            return (KeyCode::Char('b'), KeyModifiers::CONTROL);
                        } else if clean == "ctrl+space" || clean == "ctrl-space" {
                            return (KeyCode::Char(' '), KeyModifiers::CONTROL);
                        }
                    }
                }
            }
        }
    }
    // Default to Ctrl+A (standard old Herdr / screen / tmux prefix)
    (KeyCode::Char('a'), KeyModifiers::CONTROL)
}

/// The byte a terminal sends for Ctrl+<c>, when that is a control byte at all.
///
/// `'a'..='z'` map to 1..=26 and the rest are the well-known table. Folding `' '`
/// into the subtraction was the bug: `(' ' - 'a') + 1` saturates to 1, which is
/// `Ctrl+A`, so a `Ctrl+Space` prefix matched the wrong key and the real one (`\0`).
fn control_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        lower @ 'a'..='z' => Some(lower as u8 - b'a' + 1),
        ' ' | '@' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        _ => None,
    }
}

impl KeymapState {
    pub fn new() -> Self {
        let (prefix_code, prefix_mods) = load_configured_prefix();
        Self::with_prefix(prefix_code, prefix_mods)
    }

    /// A keymap that uses this prefix, without reading the config file.
    pub fn with_prefix(prefix_code: KeyCode, prefix_mods: KeyModifiers) -> Self {
        Self {
            prefix_active: false,
            prefix_code,
            prefix_mods,
        }
    }

    pub fn is_prefix_active(&self) -> bool {
        self.prefix_active
    }

    pub fn is_prefix_key(&self, event: &KeyEvent) -> bool {
        let is_altgr = event.modifiers.contains(KeyModifiers::CONTROL) && event.modifiers.contains(KeyModifiers::ALT);
        if is_altgr {
            return false;
        }

        match self.prefix_code {
            KeyCode::Char(pc) => match event.code {
                KeyCode::Char(c) => {
                    let typed = c.eq_ignore_ascii_case(&pc)
                        && event.modifiers.contains(KeyModifiers::CONTROL);
                    // Terminals also deliver the control byte itself, with no modifier
                    // at all: `\x01` for Ctrl+A, `\0` for Ctrl+Space.
                    let control = control_byte(pc)
                        .map(|byte| u32::from(byte) == u32::from(c))
                        .unwrap_or(false);
                    typed || control
                }
                _ => false,
            },
            code => event.code == code && event.modifiers.contains(self.prefix_mods),
        }
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> Option<Action> {
        // Crucial for Windows: crossterm emits both Press and Release events.
        // Ignore Release events to avoid duplicate character input.
        if !is_key_press(&event) {
            return None;
        }

        // On Windows, AltGr is reported as KeyModifiers::CONTROL | KeyModifiers::ALT.
        // AltGr is used to type characters (e.g. '\', '@', '#', '~', '|', etc.) and
        // must never trigger Ctrl/Alt shortcuts or tab navigation.
        let is_altgr = event.modifiers.contains(KeyModifiers::CONTROL)
            && event.modifiers.contains(KeyModifiers::ALT);

        // The configured prefix wins over every direct shortcut, and it is checked
        // first: a direct shortcut spelling the same key as the prefix would
        // otherwise fire and the prefix could never be typed at all.
        if !is_altgr && !self.prefix_active && self.is_prefix_key(&event) {
            self.prefix_active = true;
            return None;
        }

        // While the prefix is armed the next key belongs to the prefix table.
        // These shortcuts used to fire first and return without clearing the
        // prefix, so `Ctrl+A` followed by one of them left it armed and the next
        // thing typed in the pane was read as a prefix command.
        if !is_altgr && !self.prefix_active {
            // Direct Tab navigation:
            // - Next tab: Ctrl+Tab, Ctrl+PageDown
            // - Previous tab: Ctrl+Shift+Tab, Ctrl+PageUp
            //
            // Shift+Tab never reaches this client on purpose: agents and CLIs use
            // it for themselves (AGY switches its plan mode with it), so it is
            // forwarded to the pane like any other key.
            match event.code {
                KeyCode::Tab if event.modifiers.contains(KeyModifiers::CONTROL) => {
                    if event.modifiers.contains(KeyModifiers::SHIFT) {
                        return Some(Action::PrevTab);
                    } else {
                        return Some(Action::NextTab);
                    }
                }
                // Ctrl+Shift+Tab arrives as BackTab on some terminals; the bare
                // Shift+Tab form is left alone below.
                KeyCode::BackTab if event.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(Action::PrevTab);
                }
                KeyCode::PageDown if event.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(Action::NextTab);
                }
                KeyCode::PageUp if event.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(Action::PrevTab);
                }
                KeyCode::PageUp if event.modifiers.contains(KeyModifiers::SHIFT) => {
                    return Some(Action::ScrollUp(15));
                }
                KeyCode::PageDown if event.modifiers.contains(KeyModifiers::SHIFT) => {
                    return Some(Action::ScrollDown(15));
                }
                // Ctrl+B belongs to the program in the pane (backward-char in
                // many prompts): the sidebar toggles only with the prefix + b.
                // Direct paste shortcuts: Ctrl+Shift+V, Shift+Insert, Ctrl+V
                KeyCode::Char(c)
                    if (c == 'v' || c == 'V')
                        && event.modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT) =>
                {
                    return Some(Action::Paste);
                }
                KeyCode::Insert if event.modifiers.contains(KeyModifiers::SHIFT) => {
                    return Some(Action::Paste);
                }
                KeyCode::Char(c)
                    if (c == 'v' || c == 'V') && event.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    return Some(Action::Paste);
                }
                // Direct tab switching with Ctrl+1..9 or Alt+1..9 (old Herdr [keys.indexed] tabs = "ctrl")
                KeyCode::Char(c @ '1'..='9')
                    if event.modifiers.contains(KeyModifiers::CONTROL)
                        || event.modifiers.contains(KeyModifiers::ALT) =>
                {
                    let idx = (c as u8 - b'1') as usize;
                    return Some(Action::SelectTab(idx));
                }
                KeyCode::Char('0')
                    if event.modifiers.contains(KeyModifiers::CONTROL)
                        || event.modifiers.contains(KeyModifiers::ALT) =>
                {
                    return Some(Action::SelectTab(9));
                }
                // Direct close active tab with Ctrl+Shift+W
                KeyCode::Char(c)
                    if (c == 'w' || c == 'W')
                        && event.modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT) =>
                {
                    return Some(Action::CloseActiveTerminal);
                }
                _ => {}
            }
        }

        if self.prefix_active {
            self.prefix_active = false;

            // Double prefix or prefix + letter sends literal character to PTY (e.g. Ctrl+A Ctrl+A or Ctrl+A a)
            if self.is_prefix_key(&event)
                || match (self.prefix_code, event.code) {
                    (KeyCode::Char(pc), KeyCode::Char(ec)) => pc.eq_ignore_ascii_case(&ec),
                    _ => false,
                }
            {
                let raw_byte = match self.prefix_code {
                    KeyCode::Char(c) if c.is_ascii_alphabetic() => vec![c.to_ascii_lowercase() as u8 - b'a' + 1],
                    KeyCode::Char(' ') => vec![0],
                    _ => vec![1],
                };
                return Some(Action::PassThrough(raw_byte));
            }

            // Esc cancels prefix mode
            if event.code == KeyCode::Esc {
                return None;
            }

            match event.code {
                KeyCode::Char(c @ '1'..='9') => {
                    let idx = (c as u8 - b'1') as usize;
                    Some(Action::SelectTab(idx))
                }
                KeyCode::Char('0') => Some(Action::SelectTab(9)),
                // 'n' opens a tab; NextTab stays on Right, Ctrl+Tab and
                // Ctrl+PageDown, and PrevTab on Left, Ctrl+Shift+Tab and 'p'.
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'n') => Some(Action::NewTerminal),
                // 'o' opens a window *outside* this client: a shell for one
                // command, with no tab, no name and nothing to restore.
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'o') => Some(Action::NewQuickTerminal),
                KeyCode::Right => Some(Action::NextTab),
                KeyCode::BackTab => Some(Action::PrevTab),
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'p') => Some(Action::PrevTab),
                KeyCode::Left => Some(Action::PrevTab),
                // Answering the dialog an agent waits on: `y` accepts, `Y`
                // (shift) refuses. Both only act while the tab reports `blocked`.
                // Not `a`: it is the prefix itself, and prefix + a is "send 0x01".
                KeyCode::Char('y') => Some(Action::AcceptPrompt),
                KeyCode::Char('Y') => Some(Action::RejectPrompt),
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'u') => Some(Action::ScrollUp(15)),
                KeyCode::PageUp => Some(Action::ScrollUp(15)),
                KeyCode::PageDown => Some(Action::ScrollDown(15)),
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'b') || c.eq_ignore_ascii_case(&'e') => {
                    Some(Action::ToggleSidebar)
                }
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'s') => Some(Action::FocusSidebar),
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'t') => Some(Action::FocusTerminal),
                // 'c' is the tmux spelling and still opens a tab.
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'c') => Some(Action::NewTerminal),
                // tmux/screen rename: prefix + ',' . 'r' is free here and reads
                // as "rename" for the people who reach for it.
                KeyCode::Char(c) if c == ',' || c.eq_ignore_ascii_case(&'r') => {
                    Some(Action::RenameActiveTab)
                }
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'v') => Some(Action::Paste),
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'x') || c.eq_ignore_ascii_case(&'k') => {
                    Some(Action::CloseActiveTerminal)
                }
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'d') || c.eq_ignore_ascii_case(&'q') => {
                    Some(Action::DetachClient)
                }
                KeyCode::Char(c) if c.eq_ignore_ascii_case(&'l') || c == '\x0c' => {
                    Some(Action::ForceRedraw)
                }
                _ => None,
            }
        } else {
            // Encode raw key to bytes for PTY
            encode_key_to_vt(event).map(Action::PassThrough)
        }
    }
}

fn encode_key_to_vt(event: KeyEvent) -> Option<Vec<u8>> {
    let mods = event.modifiers;
    let is_altgr = mods.contains(KeyModifiers::CONTROL) && mods.contains(KeyModifiers::ALT);

    let mut base = match event.code {
        KeyCode::Char(c) => {
            if is_altgr {
                // On Windows, AltGr is reported as KeyModifiers::CONTROL | KeyModifiers::ALT.
                // The character `c` is already the translated glyph from the keyboard layout
                // (e.g. '\', '@', '#', '~', '|', '€', etc.).
                // Do not convert to ASCII control codes and do not prefix with Esc.
                c.to_string().into_bytes()
            } else if mods.contains(KeyModifiers::CONTROL) {
                let lower = c.to_ascii_lowercase();
                if lower.is_ascii_lowercase() {
                    vec![lower as u8 - b'a' + 1]
                } else {
                    match c {
                        '@' | ' ' => vec![0],
                        '[' => vec![0x1b],
                        '\\' => vec![0x1c],
                        ']' => vec![0x1d],
                        '^' => vec![0x1e],
                        '_' => vec![0x1f],
                        _ => c.to_string().into_bytes(),
                    }
                }
            } else {
                c.to_string().into_bytes()
            }
        }
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => {
            if mods.contains(KeyModifiers::SHIFT) {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }
        }
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::F(1) => b"\x1bOP".to_vec(),
        KeyCode::F(2) => b"\x1bOQ".to_vec(),
        KeyCode::F(3) => b"\x1bOR".to_vec(),
        KeyCode::F(4) => b"\x1bOS".to_vec(),
        KeyCode::F(5) => b"\x1b[15~".to_vec(),
        KeyCode::F(6) => b"\x1b[17~".to_vec(),
        KeyCode::F(7) => b"\x1b[18~".to_vec(),
        KeyCode::F(8) => b"\x1b[19~".to_vec(),
        KeyCode::F(9) => b"\x1b[20~".to_vec(),
        KeyCode::F(10) => b"\x1b[21~".to_vec(),
        KeyCode::F(11) => b"\x1b[23~".to_vec(),
        KeyCode::F(12) => b"\x1b[24~".to_vec(),
        _ => return None,
    };

    if !is_altgr && mods.contains(KeyModifiers::ALT) && event.code != KeyCode::Esc {
        let mut alt_prefixed = vec![0x1b];
        alt_prefixed.extend(base);
        base = alt_prefixed;
    }

    Some(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_direct_tab_navigation() {
        let mut km = KeymapState::new();

        // Ctrl + Tab -> NextTab
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::CONTROL)),
            Some(Action::NextTab)
        );

        // Ctrl + Shift + Tab with Tab code -> PrevTab
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::CONTROL | KeyModifiers::SHIFT)),
            Some(Action::PrevTab)
        );

        // Ctrl + Shift + Tab with BackTab code -> PrevTab
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::CONTROL | KeyModifiers::SHIFT)),
            Some(Action::PrevTab)
        );

        // Shift + Tab belongs to the program in the pane: AGY switches its plan
        // mode with it, so the client must not eat it.
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)),
            Some(Action::PassThrough(b"\x1b[Z".to_vec()))
        );
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Some(Action::PassThrough(b"\x1b[Z".to_vec()))
        );
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)),
            Some(Action::PassThrough(b"\x1b[Z".to_vec()))
        );

        // Ctrl + PageDown -> NextTab
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL)),
            Some(Action::NextTab)
        );

        // Ctrl + PageUp -> PrevTab
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL)),
            Some(Action::PrevTab)
        );

        // Plain Tab must pass through to PTY for autocomplete
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
            Some(Action::PassThrough(vec![b'\t']))
        );

        // Shift + PageUp -> ScrollUp(15)
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::SHIFT)),
            Some(Action::ScrollUp(15))
        );

        // Shift + PageDown -> ScrollDown(15)
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::SHIFT)),
            Some(Action::ScrollDown(15))
        );
    }

    #[test]
    fn test_prefix_navigation() {
        let mut km = KeymapState::new();

        // km.prefix_code should be Ctrl + A (loaded from config.toml or default)
        let prefix_code = km.prefix_code;
        let prefix_mods = km.prefix_mods;

        // Activate prefix
        assert_eq!(
            km.handle_key(KeyEvent::new(prefix_code, prefix_mods)),
            None
        );

        // 'n' opens a tab; the arrows and Ctrl+Tab move between tabs.
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            Some(Action::NewTerminal)
        );
        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)),
            Some(Action::NextTab)
        );

        // Activate prefix again
        assert_eq!(
            km.handle_key(KeyEvent::new(prefix_code, prefix_mods)),
            None
        );

        // 'p' for PrevTab
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)),
            Some(Action::PrevTab)
        );

        // Activate prefix again and send same prefix -> PassThrough
        assert_eq!(
            km.handle_key(KeyEvent::new(prefix_code, prefix_mods)),
            None
        );
        assert!(matches!(
            km.handle_key(KeyEvent::new(prefix_code, prefix_mods)),
            Some(Action::PassThrough(_))
        ));

        // Direct Ctrl+1 -> SelectTab(0)
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::CONTROL)),
            Some(Action::SelectTab(0))
        );

        // Case-insensitive / ASCII 1 prefix activation
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('\x01'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            Some(Action::CloseActiveTerminal)
        );

        // Prefix + k -> CloseActiveTerminal
        assert_eq!(
            km.handle_key(KeyEvent::new(prefix_code, prefix_mods)),
            None
        );
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE)),
            Some(Action::CloseActiveTerminal)
        );

        // Direct Ctrl+Shift+W -> CloseActiveTerminal
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL | KeyModifiers::SHIFT)),
            Some(Action::CloseActiveTerminal)
        );

        // Direct Ctrl+Shift+V -> Paste
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL | KeyModifiers::SHIFT)),
            Some(Action::Paste)
        );

        // Shift+Insert -> Paste
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Insert, KeyModifiers::SHIFT)),
            Some(Action::Paste)
        );

        // Direct Ctrl+V -> Paste
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)),
            Some(Action::Paste)
        );
    }

    #[test]
    fn test_altgr_characters() {
        let mut km = KeymapState::new();

        // AltGr on Windows is reported as CONTROL | ALT
        // AltGr + ' -> '\'
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL | KeyModifiers::ALT)),
            Some(Action::PassThrough(b"\\".to_vec()))
        );

        // AltGr + Q -> '@'
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::CONTROL | KeyModifiers::ALT)),
            Some(Action::PassThrough(b"@".to_vec()))
        );

        // AltGr + 1 -> '|'
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('|'), KeyModifiers::CONTROL | KeyModifiers::ALT)),
            Some(Action::PassThrough(b"|".to_vec()))
        );

        // AltGr + 3 -> '#'
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('#'), KeyModifiers::CONTROL | KeyModifiers::ALT)),
            Some(Action::PassThrough(b"#".to_vec()))
        );

        // AltGr + 4 -> '~'
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('~'), KeyModifiers::CONTROL | KeyModifiers::ALT)),
            Some(Action::PassThrough(b"~".to_vec()))
        );

        // AltGr + E -> '€'
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('€'), KeyModifiers::CONTROL | KeyModifiers::ALT)),
            Some(Action::PassThrough("€".as_bytes().to_vec()))
        );

        // Regular Ctrl + \ should still send 0x1c (SIGQUIT)
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL)),
            Some(Action::PassThrough(vec![0x1c]))
        );
    }

    #[test]
    fn test_prefix_rename_tab() {
        let mut km = KeymapState::new();
        let prefix_code = km.prefix_code;
        let prefix_mods = km.prefix_mods;

        // tmux/screen convention: prefix + ',' renames the active tab.
        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char(','), KeyModifiers::NONE)),
            Some(Action::RenameActiveTab)
        );

        // 'r' names the same action and stays out of NextTab's way.
        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
            Some(Action::RenameActiveTab)
        );

        // Prefix + n opens a tab, and prefix + c still does the same.
        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            Some(Action::NewTerminal)
        );
        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)),
            Some(Action::NewTerminal)
        );
    }

    /// A throwaway shell is one key away, and it is not a tab: `o` stays out of
    /// the way of `n` and `c`, which do create one.
    #[test]
    fn test_prefix_opens_a_quick_terminal_window() {
        let mut km = KeymapState::new();
        let prefix_code = km.prefix_code;
        let prefix_mods = km.prefix_mods;

        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)),
            Some(Action::NewQuickTerminal)
        );

        // The same key without the prefix belongs to the program in the pane.
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)),
            Some(Action::PassThrough(b"o".to_vec()))
        );
    }

    #[test]
    fn test_prefix_answers_a_blocked_agent() {
        let mut km = KeymapState::new();
        let prefix_code = km.prefix_code;
        let prefix_mods = km.prefix_mods;

        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            Some(Action::AcceptPrompt)
        );

        assert_eq!(km.handle_key(KeyEvent::new(prefix_code, prefix_mods)), None);
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            Some(Action::RejectPrompt)
        );
    }

    #[test]
    fn test_prefix_force_redraw() {
        let mut km = KeymapState::new();
        let prefix_code = km.prefix_code;
        let prefix_mods = km.prefix_mods;

        // Activate prefix
        km.handle_key(KeyEvent::new(prefix_code, prefix_mods));
        assert!(km.is_prefix_active());

        // Press 'l' or Ctrl+'l' -> ForceRedraw
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL)),
            Some(Action::ForceRedraw)
        );
        assert!(!km.is_prefix_active());

        // Test with bare 'l'
        km.handle_key(KeyEvent::new(prefix_code, prefix_mods));
        assert!(km.is_prefix_active());
        assert_eq!(
            km.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)),
            Some(Action::ForceRedraw)
        );
    }
}
