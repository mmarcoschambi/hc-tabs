//! Answering a blocked agent from the tab bar.
//!
//! When an agent stops on a question — a permission dialog, a confirmation —
//! answering it used to cost a tab switch plus an Enter. `herdr-core` already
//! types into a terminal by address (`terminal.keys`), so the question and a
//! button that presses Enter for the user fit in the free columns at the right
//! of the tab bar: no extra row, so the viewport height never changes and no
//! `Frame::resize` is sent to any PTY.
//!
//! What the button sends is exactly one key, and Enter confirms whatever the
//! program highlighted. That is why the question the agent asked is drawn next
//! to the button: nothing is approved off-screen and nothing is guessed.

use serde_json::Value;

use crate::protocol::types::Terminal;

/// The state an agent reports while it waits for an answer.
pub const BLOCKED: &str = "blocked";

/// The button, in the columns it always occupies at the right edge of the bar.
pub const BUTTON_LABEL: &str = "↵ approve";
/// `BUTTON_LABEL` in columns; pinned by a test because it anchors the layout.
pub const BUTTON_WIDTH: usize = 9;

/// The `?` that marks the hint as a question, and the gap before the button.
const PREFIX: &str = " ? ";
const GAP: &str = "  ";

/// Shortest question worth drawing. Below this the bar stays clean: a two-letter
/// question says nothing and still costs the user a stray click.
const MIN_QUESTION: usize = 8;

/// Whether this terminal is waiting for the user.
pub fn is_blocked(term: &Terminal) -> bool {
    term.status
        .as_ref()
        .is_some_and(|status| status.state == BLOCKED)
}

/// The agent's own words about what it waits for: first useful line, no
/// markdown, one line. Falls back to the tab name when the program said nothing.
pub fn question(term: &Terminal) -> String {
    let name = term.display_name();
    let Some(msg) = term.status.as_ref().and_then(|s| s.msg.as_deref()) else {
        return name.to_string();
    };

    let Some(line) = msg
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
    else {
        return name.to_string();
    };

    // Markdown emphasis and code ticks are noise on one tab-bar line.
    let cleaned = line.replace("**", "").replace('`', "");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {collapsed}")
    }
}

/// The call that presses Enter in `address` once it has been quiet.
///
/// `terminal.keys` rather than `terminal.send`: the user is answering a dialog,
/// not typing a command, so nothing is pasted and nothing gets a stray newline.
pub fn approve_call(address: &str) -> (&'static str, Value) {
    (
        "terminal.keys",
        serde_json::json!({ "terminal": address, "keys": ["enter"] }),
    )
}

/// Where the hint goes, in absolute columns of the tab bar.
pub struct Hint {
    /// The question, already padded and ending where the button starts.
    pub text: String,
    /// First column of the text: everything before it stays the bar background.
    pub first_col: usize,
    /// First column of the button.
    pub button_start: usize,
}

impl Hint {
    /// Whether a click at `col` is on the button and not on the question.
    pub fn is_button_click(&self, col: usize) -> bool {
        col >= self.button_start && col < self.button_start + BUTTON_WIDTH
    }
}

/// Lay the hint out between `start` (first free column after the tabs) and the
/// right edge of the bar.
///
/// The button is right-aligned so it never moves, which is what makes it usable
/// without reading the bar: the same place, every time. The question takes
/// whatever is left and is cut with `…` when the window is narrow.
pub fn layout(start: usize, cols: usize, question: &str) -> Option<Hint> {
    let button_start = cols.checked_sub(BUTTON_WIDTH)?;
    let room = button_start.checked_sub(start + PREFIX.len() + GAP.len())?;
    if room < MIN_QUESTION {
        return None;
    }

    let text = format!("{PREFIX}{}{GAP}", crate::width::truncate(question, room));
    let first_col = button_start.checked_sub(crate::width::display_width(&text))?;
    if first_col < start {
        return None;
    }

    Some(Hint {
        text,
        first_col,
        button_start,
    })
}

/// Which tab the button answers, plus where it is drawn.
///
/// The first blocked tab in the strip wins: with two agents waiting, the one the
/// user has seen longest is the one to unblock first, and the question says
/// which tab it is.
pub fn hint<'a, I>(terminals: I, start: usize, cols: usize) -> Option<(usize, Hint)>
where
    I: IntoIterator<Item = &'a Terminal>,
{
    let mut blocked = None;
    for (idx, term) in terminals.into_iter().enumerate() {
        if is_blocked(term) {
            blocked = Some((idx, term));
            break;
        }
    }

    let (idx, term) = blocked?;
    let hint = layout(start, cols, &question(term))?;
    Some((idx, hint))
}

