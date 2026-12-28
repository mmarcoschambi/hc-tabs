//! The chrome's glyph set, and the plain-ASCII table a console font can actually draw.
//!
//! A classic console — `conhost.exe` — may only use the fonts Windows lists for it.
//! On this machine that list is Consolas and Lucida Console, and neither carries the
//! emoji and the symbols this crate draws, so every icon arrived as an empty box.
//! Windows Terminal and Alacritty go through DirectWrite, which finds any installed
//! font, so there the real glyphs are what you want.
//!
//! `HC_TABS_ASCII=1` switches the table. Nothing else changes: every width in this
//! crate is measured from the string it draws, so a one-column replacement keeps the
//! tab cards and the sidebar border where they were.

use std::sync::OnceLock;

/// Every icon the chrome draws. One field per icon, so a screen can be swapped
/// without any call site knowing which table is active.
///
/// The box drawing (│ ─ ┌ ┐ └ ┘), the strip carets (‹ ›), the block cursor (█) and
/// the ellipsis are not here: Consolas draws them, so they need no replacement.
pub struct Glyphs {
    /// A folder row in the sidebar.
    pub folder_closed: &'static str,
    /// The same row once it is expanded.
    pub folder_open: &'static str,
    /// Next to the root name while the sidebar is pinned.
    pub pin: &'static str,
    /// Opens the sidebar filter line.
    pub search: &'static str,
    /// A tab whose agent wants attention.
    pub crash: &'static str,
    /// The `agy` agent.
    pub spark: &'static str,
    /// The `opencode` agent.
    pub option: &'static str,
    /// The `pi` agent.
    pub pi: &'static str,
    /// A tab with nothing of its own to say.
    pub prompt: &'static str,
    /// A tab whose agent failed.
    pub error: &'static str,
    /// Ahead of the buffer on a rename card.
    pub pencil: &'static str,
}

impl Glyphs {
    /// Every glyph in a fixed order, so a test can walk the table without listing it
    /// twice and drift from the struct.
    pub fn all(&self) -> [&'static str; 11] {
        [
            self.folder_closed,
            self.folder_open,
            self.pin,
            self.search,
            self.crash,
            self.spark,
            self.option,
            self.pi,
            self.prompt,
            self.error,
            self.pencil,
        ]
    }
}

/// What Windows Terminal and Alacritty show: the real glyphs.
pub static UNICODE: Glyphs = Glyphs {
    folder_closed: "📁",
    folder_open: "📂",
    pin: "📌",
    search: "🔍",
    crash: "💥",
    spark: "✦",
    option: "⌥",
    pi: "π",
    prompt: "❯",
    error: "✖",
    pencil: "✎",
};

/// What a classic console can draw: one column each, all of it inside ASCII.
///
/// The characters are picked to stay readable rather than to look like the originals:
/// `+`/`-` for a closed and an open folder, `*` for the pin, `!` for the tab that
/// wants attention, `x` for the one that failed.
pub static ASCII: Glyphs = Glyphs {
    folder_closed: "+",
    folder_open: "-",
    pin: "*",
    search: "?",
    crash: "!",
    spark: "^",
    option: "=",
    pi: "p",
    prompt: ">",
    error: "x",
    pencil: "#",
};

/// The table for a choice, without touching the environment.
pub fn table(ascii: bool) -> &'static Glyphs {
    if ascii {
        &ASCII
    } else {
        &UNICODE
    }
}

/// Whether a raw `HC_TABS_ASCII` value asks for the ASCII table.
///
/// Only `1` does, ignoring surrounding spaces. A typo, a `true`, an empty value or an
/// unset variable all keep the real glyphs, which is the setting that cannot be wrong
/// on a host that has fonts.
pub fn ascii_from(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("1"))
}

/// The table this process draws with, read once.
///
/// Read once so two calls in the same frame cannot disagree: a table that changed
/// between measuring a row and writing it would misalign that row by one column.
pub fn current() -> &'static Glyphs {
    static CHOICE: OnceLock<bool> = OnceLock::new();
    let ascii = *CHOICE.get_or_init(|| ascii_from(std::env::var("HC_TABS_ASCII").ok().as_deref()));
    table(ascii)
}
