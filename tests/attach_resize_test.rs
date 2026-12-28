//! When an attach sends `Frame::resize`.
//!
//! Switching to a tab that runs an inline TUI used to clear and reflow the whole
//! screen. Two resizes per switch did that: the attach branch (which only sends
//! one when the size is news) and the stream auto-adopt that ran before the core
//! answered (which sent one unconditionally). The auto-adopt frame is gone, so
//! this decision is the only thing standing between the user and a full redraw on
//! every switch — and it has to keep answering "yes" on the first visit, or the
//! pane stays at the size the previous tab left it at.

use hc_tabs::attach::{core_size, needs_resize, AttachAnswer, PendingAttaches};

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

/// Only the answer to a `terminal.attach` this client sent is one.
///
/// Channel 0 carries every RPC answer, and an error answer has no `result`:
/// the `doc.set` that loses an optimistic-concurrency race between two windows
/// looked exactly like a failed attach, so it was painted as "this terminal
/// cannot be attached" over the tab in front while its stream kept running.
#[test]
fn a_document_write_that_lost_a_version_race_is_never_an_attach_answer() {
    let mut pending = PendingAttaches::new();
    pending.insert(31, "t-alpha");

    let conflict = br#"{"jsonrpc":"2.0","id":32,"error":{"code":-32000,"message":"document \"herdr-app\" is at version 7, not 6"}}"#;
    assert!(
        pending.take_answer(conflict).is_none(),
        "a doc.set answer is not an attach answer"
    );

    let untracked = br#"{"jsonrpc":"2.0","id":99,"error":{"code":-32000,"message":"no such terminal"}}"#;
    assert!(
        pending.take_answer(untracked).is_none(),
        "an answer nobody is waiting for is not an attach answer"
    );

    assert_eq!(pending.len(), 1, "neither answer claims the attach in flight");

    let answered = br#"{"jsonrpc":"2.0","id":31,"error":{"code":-32000,"message":"terminal finished"}}"#;
    let (address, answer) = pending.take_answer(answered).expect("the tracked attach answers");
    assert_eq!(address, "t-alpha");
    assert!(
        matches!(answer, AttachAnswer::Failed(ref err) if err.message == "terminal finished"),
        "the core's reason reaches the pane"
    );

    assert!(
        pending.take_answer(answered).is_none(),
        "an id is answered once: the same error must not be replayed onto a pane"
    );
    assert!(pending.is_empty());
}

/// The pane that asked owns the answer, not the tab in front.
///
/// A failed attach used to paint `show_unattachable` on `active_tab_idx`: the
/// user switched tabs while the answer was in flight and lost the pane they
/// were looking at.
#[test]
fn an_attach_error_resolves_to_the_pane_that_asked() {
    let mut pending = PendingAttaches::new();
    pending.insert(40, "t-alpha");
    pending.insert(41, "t-beta");

    let failed = br#"{"jsonrpc":"2.0","id":40,"error":{"code":-32000,"message":"terminal finished"}}"#;
    let (address, answer) = pending.take_answer(failed).expect("the answer belongs to an attach");
    assert_eq!(address, "t-alpha", "the answer names the pane that asked for it");
    assert!(matches!(answer, AttachAnswer::Failed(_)));
    assert_eq!(
        pending.len(),
        1,
        "the other attach is still in flight"
    );

    let ok = br#"{"jsonrpc":"2.0","id":41,"result":{"channel":7,"terminal":{"address":"t-beta","name":"shell","title":"","state":"live","labels":{}}}}"#;
    let (address, answer) = pending.take_answer(ok).expect("the second attach answers too");
    assert_eq!(address, "t-beta");
    match answer {
        AttachAnswer::Attached(att) => {
            assert_eq!(att.channel, 7);
            assert_eq!(att.terminal.address, "t-beta");
        }
        AttachAnswer::Failed(err) => panic!("expected a stream, got an error: {}", err.message),
    }
    assert!(pending.is_empty());
}

/// A terminal the core removed can never answer, so its request goes away with
/// it instead of waiting forever in the map.
#[test]
fn closing_a_terminal_drops_its_pending_attach() {
    let mut pending = PendingAttaches::new();
    pending.insert(50, "t-alpha");
    pending.insert(51, "t-beta");

    pending.forget_terminal("t-alpha");

    assert_eq!(pending.len(), 1);
    let late = br#"{"jsonrpc":"2.0","id":50,"error":{"code":-32000,"message":"no such terminal"}}"#;
    assert!(
        pending.take_answer(late).is_none(),
        "a closed terminal's answer must not reach a pane"
    );
    let still_waiting = br#"{"jsonrpc":"2.0","id":51,"error":{"code":-32000,"message":"still there"}}"#;
    assert!(
        pending.take_answer(still_waiting).is_some(),
        "only the closed terminal's entry is dropped"
    );
}
