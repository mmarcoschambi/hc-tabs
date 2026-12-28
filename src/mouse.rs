//! What the mouse means, before anything acts on it.
//!
//! The event loop used to answer this inline: which band of the window the pointer is
//! in, which card of the tab bar it hit, which row of the tree, which cell inside the
//! pane. All of it is arithmetic over geometry, so it lives here, where it can be
//! tested without a window, a core or a stream.

use std::time::{Duration, Instant};

use crate::approve;
use crate::protocol::types::Terminal;
use crate::tabstrip;

/// How long after a click on a card the next one counts as a double click.
pub const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(350);

/// A click jiggles by a column or two; only a real drag reorders the strip.
pub const DRAG_THRESHOLD_COLS: u16 = 2;

/// Where a pointer event lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    TabBar,
    Sidebar,
    Pane,
}

/// The geometry the routing needs, resolved once per event.
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub tab_bar_row: u16,
    pub term_row_offset: u16,
    pub sidebar_width: u16,
}

impl Geometry {
    fn pane_col_offset(&self) -> usize {
        if self.sidebar_width > 0 {
            self.sidebar_width as usize + 1
        } else {
            0
        }
    }
}

/// The tab bar owns its whole row, sidebar or not: the cards are drawn across the
/// screen width, so a click on the first ones is not a sidebar click. The sidebar owns
/// the left columns below the bar; everything else belongs to the pane.
pub fn target(geometry: Geometry, row: u16, column: u16) -> Target {
    if row == geometry.tab_bar_row {
        Target::TabBar
    } else if geometry.sidebar_width > 0 && column < geometry.sidebar_width {
        Target::Sidebar
    } else {
        Target::Pane
    }
}

/// What a click in the tab bar hit, in the order the bar is drawn: cards, the `+`
/// button, then the approval button of a blocked tab at the right edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabBarHit {
    Tab(usize),
    NewTab,
    Approve(usize),
    Nothing,
}

pub fn tab_bar_hit(
    column: usize,
    terminals: &[Terminal],
    strip: &tabstrip::StripFrame<'_>,
    cols: u16,
) -> TabBarHit {
    // The strip is the one the renderer drew, never a second calculation: the bar
    // gives up columns for the create card and for its own notice, so a copy of the
    // arithmetic here put clicks on the tab to the left of the one that was clicked.
    if let Some(idx) = strip.hit(column) {
        return TabBarHit::Tab(idx);
    }

    let tabs_end = strip.total_col();
    if column >= tabs_end && column < tabs_end + tabstrip::NEW_TAB_BUTTON_WIDTH {
        return TabBarHit::NewTab;
    }

    // The right edge answers a blocked agent, starting where the `+` button ends:
    // the same column the renderer started the hint from.
    let hint_start = tabs_end + tabstrip::NEW_TAB_WIDTH;
    match approve::hint(terminals, hint_start, cols as usize) {
        Some((idx, hint)) if hint.is_button_click(column) => TabBarHit::Approve(idx),
        _ => TabBarHit::Nothing,
    }
}

/// A second click on the same card, soon enough, renames it.
pub fn is_double_click(previous: Option<(Instant, usize)>, tab: usize, now: Instant) -> bool {
    previous
        .filter(|(at, last)| *last == tab && now.duration_since(*at) < DOUBLE_CLICK_WINDOW)
        .is_some()
}

/// Whether the pointer travelled far enough from where the drag started.
pub fn dragging(start_column: u16, current_column: u16) -> bool {
    start_column.abs_diff(current_column) >= DRAG_THRESHOLD_COLS
}

/// The tree row a click landed on. Row 0 of the sidebar is the header, so a click
/// there selects nothing; past the last entry is past the tree.
pub fn sidebar_row(click_row: u16, scroll_offset: usize, entries: usize) -> Option<usize> {
    let index = scroll_offset + usize::from(click_row.checked_sub(1)?);
    (index < entries).then_some(index)
}

/// The pane-relative, one-based cell a window position maps to.
pub fn pane_cell(column: u16, row: u16, geometry: Geometry) -> (u16, u16) {
    let pane_column = usize::from(column)
        .saturating_sub(geometry.pane_col_offset())
        .saturating_add(1) as u16;
    let pane_row = usize::from(row)
        .saturating_sub(usize::from(geometry.term_row_offset))
        .saturating_add(1) as u16;
    (pane_column, pane_row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    const COLS: u16 = 80;

    fn term(address: &str, title: &str) -> Terminal {
        serde_json::from_value(json!({
            "address": address, "title": title, "state": "live",
            "labels": {}, "cwd": "C:/dev/work",
        }))
        .expect("terminal json")
    }

    fn blocked(address: &str) -> Terminal {
        serde_json::from_value(json!({
            "address": address, "title": "pi", "state": "live",
            "labels": {}, "cwd": "C:/dev/work",
            "status": {"state": "blocked", "detail": "waiting"},
        }))
        .expect("blocked terminal json")
    }

    fn sized(sidebar_width: u16) -> Geometry {
        Geometry {
            tab_bar_row: 0,
            term_row_offset: 1,
            sidebar_width,
        }
    }

    #[test]
    fn the_bar_owns_its_row_even_where_the_sidebar_starts() {
        let geometry = sized(20);
        assert_eq!(target(geometry, 0, 0), Target::TabBar);
        assert_eq!(target(geometry, 0, 60), Target::TabBar);
        assert_eq!(target(geometry, 3, 5), Target::Sidebar);
        assert_eq!(target(geometry, 3, 20), Target::Pane);
        // With the sidebar closed nothing on the left belongs to it.
        assert_eq!(target(sized(0), 3, 0), Target::Pane);
    }

    /// The strip the renderer would have drawn for these widths, with `reserve`
    /// columns already given up for what shares the row with the cards.
    fn frame_of<'a>(
        widths: &'a [usize],
        active: usize,
        cols: u16,
        reserve: usize,
    ) -> tabstrip::StripFrame<'a> {
        tabstrip::StripFrame::new(
            widths,
            tabstrip::layout(widths, active, cols as usize - reserve),
        )
    }

    #[test]
    fn the_cards_the_button_and_the_hint_do_not_overlap() {
        let terminals = vec![term("t1", "one"), term("t2", "two")];
        let widths = tabstrip::tab_widths(&terminals, 0, &HashMap::new(), 0);
        let frame = frame_of(&widths, 0, COLS, tabstrip::NEW_TAB_WIDTH);

        assert_eq!(tab_bar_hit(1, &terminals, &frame, COLS), TabBarHit::Tab(0));
        // The cards are as wide as their names: ask where the second one starts
        // instead of guessing a column.
        let second = (0..COLS as usize)
            .find(|col| tab_bar_hit(*col, &terminals, &frame, COLS) == TabBarHit::Tab(1))
            .expect("the second card is hit somewhere");
        assert!(second > 0);

        let tabs_end = frame.total_col();
        assert_eq!(
            tab_bar_hit(tabs_end, &terminals, &frame, COLS),
            TabBarHit::NewTab
        );
        assert_eq!(
            tab_bar_hit(
                tabs_end + tabstrip::NEW_TAB_BUTTON_WIDTH - 1,
                &terminals,
                &frame,
                COLS
            ),
            TabBarHit::NewTab
        );
        assert_eq!(
            tab_bar_hit(
                tabs_end + tabstrip::NEW_TAB_BUTTON_WIDTH,
                &terminals,
                &frame,
                COLS
            ),
            TabBarHit::Nothing
        );
    }

    #[test]
    fn the_blocked_button_is_hit_where_the_renderer_drew_it() {
        let terminals = vec![term("t1", "one"), blocked("t2")];
        let widths = tabstrip::tab_widths(&terminals, 0, &HashMap::new(), 0);
        let frame = frame_of(&widths, 0, COLS, tabstrip::NEW_TAB_WIDTH);

        let hint_start = frame.total_col() + tabstrip::NEW_TAB_WIDTH;
        let (idx, hint) = approve::hint(&terminals, hint_start, COLS as usize).expect("a hint");

        assert_eq!(idx, 1);
        assert_eq!(
            tab_bar_hit(hint.button_start, &terminals, &frame, COLS),
            TabBarHit::Approve(1)
        );
        // The question before the button is not the button.
        assert_eq!(
            tab_bar_hit(hint.first_col, &terminals, &frame, COLS),
            TabBarHit::Nothing
        );
    }

    #[test]
    fn a_second_click_in_the_window_renames_and_a_late_one_does_not() {
        let now = Instant::now();
        assert!(is_double_click(Some((now, 2)), 2, now + Duration::from_millis(100)));
        assert!(!is_double_click(Some((now, 2)), 3, now + Duration::from_millis(100)));
        assert!(!is_double_click(Some((now, 2)), 2, now + Duration::from_secs(1)));
        assert!(!is_double_click(None, 2, now));
    }

    #[test]
    fn a_jiggle_is_not_a_drag() {
        assert!(dragging(10, 12));
        assert!(dragging(12, 10));
        assert!(!dragging(10, 11));
        assert!(!dragging(10, 10));
    }

    #[test]
    fn the_tree_row_skips_the_header_and_the_overflow() {
        assert_eq!(sidebar_row(0, 0, 10), None, "the header is not an entry");
        assert_eq!(sidebar_row(1, 0, 10), Some(0));
        assert_eq!(sidebar_row(3, 4, 10), Some(6), "scroll moves the row");
        assert_eq!(sidebar_row(10, 0, 10), Some(9), "the last entry");
        assert_eq!(sidebar_row(11, 0, 10), None, "past the last entry");
    }

    #[test]
    fn a_pane_cell_is_relative_and_one_based() {
        let geometry = sized(20);
        // First pane column: just right of the sidebar border.
        assert_eq!(pane_cell(21, 1, geometry), (1, 1));
        // Third window row maps to the second pane row.
        assert_eq!(pane_cell(30, 3, geometry), (10, 3));
        // Without a sidebar the pane starts at the window's first column.
        assert_eq!(pane_cell(0, 1, sized(0)), (1, 1));
        // A position inside the sidebar never underflows into a huge column.
        assert_eq!(pane_cell(5, 1, geometry), (1, 1));
    }
}
