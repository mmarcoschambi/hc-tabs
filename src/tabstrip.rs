//! The tab strip as data: where a click landed, what a rename means, and the
//! order the user dragged the tabs into.
//!
//! `herdr-core` has no `terminal.reorder`, and the order has to survive a
//! restart of this client, so it lives in a label (`herdr.order`) next to the
//! name (`herdr.tab`). Everything here is pure: the caller does the RPC and the
//! repaint, and the tests can pin the behavior without a core.

use std::collections::HashMap;

use crate::protocol::types::Terminal;
use crate::render::{calc_tab_width, TabBarPosition};

/// Label carrying the name the user gave a tab; `Terminal::display_name` reads it.
pub const NAME_LABEL: &str = "herdr.tab";

/// Label carrying a tab's position in the strip.
pub const ORDER_LABEL: &str = "herdr.order";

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

fn tab_width(term: &Terminal, active_tab_idx: usize, idx: usize, unread_alerts: &HashMap<String, bool>, display_offset: usize) -> usize {
    let unread = unread_alerts.get(&term.address).copied().unwrap_or(false);
    calc_tab_width(term.display_name(), idx == active_tab_idx, unread, display_offset)
}

/// First column after the last tab, where the `+` button starts.
pub fn tabs_end_col(
    terminals: &[Terminal],
    active_tab_idx: usize,
    unread_alerts: &HashMap<String, bool>,
    display_offset: usize,
) -> usize {
    terminals
        .iter()
        .enumerate()
        .map(|(idx, term)| tab_width(term, active_tab_idx, idx, unread_alerts, display_offset) + 1)
        .sum()
}

/// First column after the last card that actually fits on screen.
///
/// This mirrors the drawing loop, which stops at the first card that would cross
/// the right edge. The approve hint is placed from this column, so a strip that
/// is cut short never puts the hint on top of a tab it did not draw.
pub fn drawn_tabs_end(
    terminals: &[Terminal],
    active_tab_idx: usize,
    unread_alerts: &HashMap<String, bool>,
    display_offset: usize,
    cols: usize,
) -> usize {
    let mut start = 0;
    for (idx, term) in terminals.iter().enumerate() {
        let width = tab_width(term, active_tab_idx, idx, unread_alerts, display_offset);
        if start + width > cols {
            break;
        }
        start += width + 1;
    }
    start
}

/// Which tab a column of the tab bar belongs to. `None` is the gap after the
/// last tab, where the `+` button is.
pub fn hit_test_tab(
    col: usize,
    terminals: &[Terminal],
    active_tab_idx: usize,
    unread_alerts: &HashMap<String, bool>,
    display_offset: usize,
) -> Option<usize> {
    let mut start = 0;
    for (idx, term) in terminals.iter().enumerate() {
        let width = tab_width(term, active_tab_idx, idx, unread_alerts, display_offset);
        if col >= start && col < start + width {
            return Some(idx);
        }
        start += width + 1; // one gap column between tabs
    }
    None
}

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
