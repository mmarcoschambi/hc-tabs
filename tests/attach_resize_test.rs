//! When an attach sends `Frame::resize`.
//!
//! Switching to a tab that runs an inline TUI used to clear and reflow the whole
//! screen. Two resizes per switch did that: the attach branch (which only sends
//! one when the size is news) and the stream auto-adopt that ran before the core
//! answered (which sent one unconditionally). The auto-adopt frame is gone, so
//! this decision is the only thing standing between the user and a full redraw on
//! every switch — and it has to keep answering "yes" on the first visit, or the
//! pane stays at the size the previous tab left it at.

use hc_tabs::attach::{core_size, needs_resize};

/// The size the user's window gives the pane on this machine.
const TARGET: (u16, u16) = (148, 39);

#[test]
fn the_first_visit_to_a_tab_resizes_the_pane() {
    assert!(
        needs_resize(None, TARGET, Some((100, 30))),
        "a pane this client never sized has to be sized"
    );
}

#[test]
fn coming_back_to_a_tab_that_already_has_this_size_sends_nothing() {
    let imposed = Some((TARGET, TARGET));
    assert!(
        !needs_resize(imposed, TARGET, Some(TARGET)),
        "the pane is already that size: a second resize is the reflow the user sees"
    );
}

#[test]
fn a_window_that_changed_size_resizes_the_pane() {
    let imposed = Some(((148, 39), (148, 39)));
    assert!(needs_resize(imposed, (150, 39), Some((148, 39))));
    assert!(needs_resize(imposed, (148, 40), Some((148, 39))));
}

#[test]
fn a_pane_the_core_resized_behind_our_back_is_resized_again() {
    let imposed = Some((TARGET, TARGET));
    assert!(
        needs_resize(imposed, TARGET, Some((120, 30))),
        "another client or the program changed it: the attach takes it back"
    );
}

#[test]
fn a_core_that_reports_no_size_always_resizes() {
    let imposed = Some((TARGET, TARGET));
    assert!(
        needs_resize(imposed, TARGET, None),
        "nothing to compare against is not proof that the size is already right"
    );
    assert!(needs_resize(None, TARGET, None));
}

#[test]
fn a_size_the_core_did_not_report_yet_is_not_a_size() {
    assert_eq!(core_size(148, 39), Some((148, 39)));
    assert_eq!(core_size(148, 0), None);
    assert_eq!(core_size(0, 39), None);
    assert_eq!(core_size(0, 0), None);
}
