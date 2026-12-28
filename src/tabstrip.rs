//! The tab strip as data: where a click landed, what a rename means, and the
//! order the user dragged the tabs into.
//!
//! `herdr-core` has no `terminal.reorder`, and the order has to survive a
//! restart of this client, so it lives in a label (`herdr.order`) next to the
//! name (`herdr.tab`). Everything here is pure: the caller does the RPC and the
//! repaint, and the tests can pin the behavior without a core.

use std::collections::HashMap;
use std::io::Write;

use crate::protocol::types::Terminal;
use crate::render::{calc_tab_width, TabBarPosition};

/// Label carrying the name the user gave a tab; `Terminal::display_name` reads it.
pub const NAME_LABEL: &str = "herdr.tab";

/// Label carrying a tab's position in the strip.
pub const ORDER_LABEL: &str = "herdr.order";

/// Whether `name` belongs to a live terminal other than `except`.
///
/// `core` is the whole core's names (name -> address), because a name is unique
/// across every space and this window only shows one of them. `None` while the
/// answer is still on its way: the terminals at hand are the only ones that can be
/// checked then, which the editors never notice — their buffer starts empty.
pub fn name_is_taken(
    terminals: &[Terminal],
    core: Option<&HashMap<String, String>>,
    except: Option<&str>,
    name: &str,
) -> bool {
    if name.is_empty() {
        return false;
    }
    if name_holder(terminals.iter(), except, name).is_some() {
        return true;
    }
    core.is_some_and(|names| {
        names
            .get(name)
            .is_some_and(|address| Some(address.as_str()) != except)
    })
}

/// The live terminal whose own name is `name`, when it is not `except`.
///
/// A name is what `hc send` resolves and the core keeps names unique, so a label
/// that repeats another terminal's name makes one tab answer for another. The
/// strip refuses it wherever a tab name is committed.
pub fn name_holder<'a, I>(terminals: I, except: Option<&str>, name: &str) -> Option<&'a Terminal>
where
    I: IntoIterator<Item = &'a Terminal>,
{
    if name.is_empty() {
        return None;
    }
    terminals.into_iter().find(|term| {
        term.state != "finished"
            && term.name.as_deref() == Some(name)
            && Some(term.address.as_str()) != except
    })
}


/// Columns the `+` button occupies after the last tab.
pub const NEW_TAB_BUTTON_WIDTH: usize = 3;

/// Screen row the tab bar is drawn on.
///
/// The bar is one row: the first one at the top, the last one at the bottom. The
/// click handler used to compare against row 0 only, so a bottom bar could not
/// be clicked at all.
pub fn tab_bar_row(position: TabBarPosition, rows: u16) -> u16 {
    match position {
        TabBarPosition::Top => 0,
        TabBarPosition::Bottom => rows.saturating_sub(1),
    }
}

/// Columns each tab of the strip takes, the active tab's scroll badge included.
pub fn tab_widths(
    terminals: &[Terminal],
    active_tab_idx: usize,
    unread_alerts: &HashMap<String, bool>,
    display_offset: usize,
) -> Vec<usize> {
    terminals
        .iter()
        .enumerate()
        .map(|(idx, term)| {
            let unread = unread_alerts.get(&term.address).copied().unwrap_or(false);
            calc_tab_width(term.display_name(), idx == active_tab_idx, unread, display_offset)
        })
        .collect()
}

/// Columns a "this many tabs stay out of view" marker takes, gap included.
///
/// Both sides cost the same, so the two markers cannot disagree about the room
/// they need: `‹12 ` and ` 12›` are four columns each. Zero when nothing is
/// hidden, which is what keeps a strip that fits free of markers.
pub fn marker_width(hidden: usize) -> usize {
    match hidden {
        0 => 0,
        n => 3 + n.ilog10() as usize,
    }
}

/// Write the marker that says how many tabs sit to the left of the window.
///
/// Written into the bar rather than built as a `String`: this runs on every frame
/// while the strip overflows, and `marker_width` is the same rule, so the two
/// cannot disagree about the columns the marker costs.
pub fn write_left_marker<W: Write>(writer: &mut W, hidden: usize) -> std::io::Result<()> {
    write!(writer, "‹{hidden} ")
}

/// Write the marker that says how many tabs sit to the right of the window.
pub fn write_right_marker<W: Write>(writer: &mut W, hidden: usize) -> std::io::Result<()> {
    write!(writer, " {hidden}›")
}

/// The tabs the strip actually draws: a window over the list, plus what it costs
/// to say how many stayed out on each side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripWindow {
    /// The first tab drawn.
    pub first: usize,
    /// One past the last tab drawn.
    pub end: usize,
    /// Columns the left marker takes, zero when `first` is the first tab.
    pub left: usize,
    /// Columns the right marker takes, zero when `end` is the last tab.
    pub right: usize,
}

impl StripWindow {
    /// Tabs hidden before the window.
    pub fn hidden_left(&self) -> usize {
        self.first
    }

    /// Tabs hidden after it.
    pub fn hidden_right(&self, len: usize) -> usize {
        len.saturating_sub(self.end)
    }

    /// Columns the drawn tabs take, each with the gap that follows it.
    ///
    /// `StripFrame` is what the drawing and the clicking use; this stays for the
    /// window itself, which is what the tests of the slide reason about.
    pub fn span(&self, widths: &[usize]) -> usize {
        let end = self.end.min(widths.len());
        widths[self.first.min(end)..end].iter().map(|w| w + 1).sum()
    }
}

/// The window that starts at `anchor` and takes as many tabs as fit in `budget`.
///
/// The marker that reports what stays out is part of the budget while it is
/// drawn, so the window is worked out with it: a tab that only fits when the
/// marker is not counted would push the marker past the edge.
///
/// One tab always comes back even when it does not fit: the caller cuts its name
/// instead, because an empty strip with a "3\u{203a}" marker says nothing useful about
/// where the tabs went.
fn window_from(anchor: usize, widths: &[usize], budget: usize) -> StripWindow {
    let len = widths.len();
    let left = marker_width(anchor);
    let mut end = anchor;
    let mut used = left;
    while end < len {
        let right = match end + 1 < len {
            true => marker_width(len - end - 1),
            false => 0,
        };
        if used + widths[end] + 1 + right > budget {
            break;
        }
        used += widths[end] + 1;
        end += 1;
    }
    if end == anchor {
        end = anchor + 1;
    }
    StripWindow {
        first: anchor,
        end,
        left,
        right: marker_width(len.saturating_sub(end)),
    }
}

/// The slice of the strip to draw, given how wide each tab is and how many
/// columns it may use.
///
/// The window always contains the active tab: it opens at the first one and
/// slides right only as far as it must. Deriving it here, instead of keeping a
/// scroll offset next to the list, is what stops the drawing and the click test
/// from drifting apart.
///
/// Work, not just output: the whole strip first, one pass. When the active tab is
/// off screen the slide starts at the furthest-left card that could still show
/// it, worked out in a second pass back from the active tab, so the loop below
/// confirms the answer instead of walking there one card at a time. The previous
/// version re-ran the whole window calculation per card: on five hundred tabs it
/// was four hundred and ninety passes on every frame.
pub fn fit(widths: &[usize], active_tab_idx: usize, budget: usize) -> StripWindow {
    let len = widths.len();
    if len == 0 {
        return StripWindow {
            first: 0,
            end: 0,
            left: 0,
            right: 0,
        };
    }
    let active = active_tab_idx.min(len - 1);
    let whole = widths.iter().map(|w| w + 1).sum::<usize>();
    if whole <= budget {
        return StripWindow {
            first: 0,
            end: len,
            left: 0,
            right: 0,
        };
    }

    // The furthest left the window may start and still show the active card. A
    // start before this one cannot contain it either, so beginning here never
    // skips the answer; and because the tabs from here to the active one already
    // fit, `window_from` returns a window holding it at once.
    let after_active = len - active - 1;
    let mut first = active;
    let mut held = widths[active] + 1;
    while first > 0 {
        let candidate = first - 1;
        let needs =
            marker_width(candidate) + held + widths[candidate] + 1 + marker_width(after_active);
        if needs > budget {
            break;
        }
        held += widths[candidate] + 1;
        first = candidate;
    }

    loop {
        let window = window_from(first, widths, budget);
        if active < window.end || first >= active {
            return window;
        }
        first += 1;
    }
}

/// Lay the strip out for `budget` columns of room, markers included.
pub fn layout(widths: &[usize], active_tab_idx: usize, budget: usize) -> StripLayout {
    StripLayout {
        window: fit(widths, active_tab_idx, budget),
        budget,
    }
}

/// A strip laid out for a bar with a known amount of room.
///
/// The window says which cards; the budget says how many columns they, their gaps
/// and both markers may share. The columns a card ends up taking are
/// [`StripLayout::card_width`], which is what the renderer draws and the click test
/// reads. One card wider than the strip is cut there, not in the renderer, so the
/// two cannot disagree about where the next thing on the bar starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripLayout {
    window: StripWindow,
    /// Columns the whole strip may use, markers included.
    budget: usize,
}

/// Nothing drawn yet: the state a renderer starts in, before its first frame.
pub const NOTHING_DRAWN: StripLayout = StripLayout {
    window: StripWindow {
        first: 0,
        end: 0,
        left: 0,
        right: 0,
    },
    budget: 0,
};

/// The strip as one frame drew it: the layout, and the columns each tab costs.
///
/// This is what the click test reads. Turning the layout into a second
/// calculation in the mouse handler is how a click landed on a tab that was never
/// drawn: the bar reserves columns for the create card and for its own notice, and
/// the handler only knew about `cols`.
#[derive(Debug, Clone, Copy)]
pub struct StripFrame<'a> {
    layout: StripLayout,
    /// Columns each tab costs before the cut, as the renderer measured them.
    widths: &'a [usize],
}

impl<'a> StripFrame<'a> {
    /// The strip a layout describes, over the columns the tabs cost.
    ///
    /// The pair is the whole point: a layout worked out against one budget and
    /// widths measured against another is what put clicks on tabs that were never
    /// drawn, twice. There is no other way in, so a caller has to say which budget
    /// it means.
    pub fn new(widths: &'a [usize], layout: StripLayout) -> Self {
        Self { layout, widths }
    }

    pub fn first(&self) -> usize {
        self.layout.window.first
    }

    pub fn end(&self) -> usize {
        self.layout.window.end
    }

    /// Tabs hidden before the window.
    pub fn hidden_left(&self) -> usize {
        self.layout.window.hidden_left()
    }

    /// Tabs hidden after it.
    pub fn hidden_right(&self) -> usize {
        self.layout.window.hidden_right(self.widths.len())
    }

    /// Columns the left marker takes.
    pub fn left(&self) -> usize {
        self.layout.window.left
    }

    /// Columns the right marker takes.
    pub fn right(&self) -> usize {
        self.layout.window.right
    }

    /// Columns the cards may share: the strip minus what the markers cost.
    pub fn cards_room(&self) -> usize {
        self.layout.budget.saturating_sub(self.left() + self.right())
    }

    /// Columns the card at `idx` took on screen, after any cut.
    pub fn width(&self, idx: usize) -> usize {
        let raw = self.widths.get(idx).copied().unwrap_or(0);
        raw.min(self.cards_room().saturating_sub(1))
    }

    /// First column after the last card: where the right marker, or the `+` when
    /// nothing was hidden on the right, starts.
    pub fn end_col(&self) -> usize {
        self.left()
            + (self.first()..self.end())
                .map(|idx| self.width(idx) + 1)
                .sum::<usize>()
    }

    /// First column after the whole strip: where the `+` button starts, and where
    /// the approve hint and the bar's notice are placed from.
    pub fn total_col(&self) -> usize {
        self.end_col() + self.right()
    }

    /// Which tab a column of the bar belongs to.
    ///
    /// `None` is the left marker, the gap past the last card, and the columns the
    /// right marker and the `+` button own.
    pub fn hit(&self, col: usize) -> Option<usize> {
        if col < self.left() {
            return None;
        }
        let mut start = self.left();
        for idx in self.first()..self.end() {
            let width = self.width(idx);
            if col >= start && col < start + width {
                return Some(idx);
            }
            start += width + 1; // one gap column between cards
        }
        None
    }
}

/// Columns the `+` button occupies once drawn: `" + "` and the gap after it.
pub const NEW_TAB_WIDTH: usize = 4;

/// Where a numbered shortcut lands.
///
/// The digits are positions in the strip, and asking for one past the last tab
/// means "the end": with five tabs, `Ctrl+A` `9` is the quick way to the last one,
/// just as `1` is the quick way to the first.
pub fn tab_index_for(number: usize, len: usize) -> Option<usize> {
    if len == 0 {
        None
    } else {
        Some(number.min(len - 1))
    }
}

/// Move one tab to another position and return where it now sits, or `None` when
/// the drag did not change anything.
pub fn move_tab(terminals: &mut Vec<Terminal>, from: usize, to: usize) -> Option<usize> {
    if from == to || from >= terminals.len() || to >= terminals.len() {
        return None;
    }
    let moved = terminals.remove(from);
    terminals.insert(to, moved);
    Some(to)
}

/// The `herdr.order` writes still needed so the current order survives: one per
/// tab whose label does not already say where it is.
pub fn order_writes(terminals: &[Terminal]) -> Vec<(String, String)> {
    terminals
        .iter()
        .enumerate()
        .filter(|(idx, term)| term.labels.get(ORDER_LABEL).map(String::as_str) != Some(idx.to_string().as_str()))
        .map(|(idx, term)| (term.address.clone(), idx.to_string()))
        .collect()
}

/// Put the tabs in their persisted order.
///
/// Tabs without the label sort to the end, keeping their relative order: that is
/// where a tab created by `terminal.run` lands.
pub fn sort_by_order(terminals: &mut [Terminal]) {
    terminals.sort_by_key(|term| {
        term.labels
            .get(ORDER_LABEL)
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(usize::MAX)
    });
}

/// One label write, in the shape `terminal.label` takes.
pub fn single_label(key: &str, value: &str) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    labels.insert(key.to_string(), value.to_string());
    labels
}

/// Apply label writes the way the core does: an empty value removes the label, so
/// a tab whose name is cleared goes back to its own title.
pub fn apply_labels(term: &mut Terminal, labels: &HashMap<String, String>) {
    for (key, value) in labels {
        if value.is_empty() {
            term.labels.remove(key);
        } else {
            term.labels.insert(key.clone(), value.clone());
        }
    }
}
