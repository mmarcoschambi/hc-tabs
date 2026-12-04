//! Closing a tab: what goes on the wire, and when the removal is allowed.
//!
//! Reported defect: closed tabs came back after restarting the client. The close
//! sent `terminal.kill` and `terminal.rm` back to back, and the core rejects the
//! removal of a live terminal with `-32000 live`, so the terminal stayed behind
//! as `finished`/`killed` and the restore planner started it again.

use hc_tabs::close::{close_steps, settle_frame, CloseStep, PendingRemovals};
use hc_tabs::protocol::frame::{Frame, KIND_DATA};
use hc_tabs::protocol::types::Terminal;

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

const LIVE_IN_SPACE: &str = r#"{
  "address": "t9", "title": "pwsh", "state": "live",
  "labels": {"herdr.space": "work", "herdr.agent": "pi"}
}"#;

const LIVE_WITHOUT_SPACE: &str = r#"{
  "address": "t9", "title": "pwsh", "state": "live", "labels": {}
}"#;

const FINISHED_IN_SPACE: &str = r#"{
  "address": "t9", "title": "pwsh", "state": "finished", "reason": "exited",
  "labels": {"herdr.space": "work"}
}"#;

fn kill_answer(id: u64, state: &str) -> Frame {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "address": "t9", "state": state, "labels": {} },
    });
    Frame::data(0, serde_json::to_vec(&body).expect("json"))
}

fn finished_event(address: &str) -> Frame {
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "event",
        "params": { "terminal": address, "type": "finished", "data": {"reason": "killed"} },
    });
    let mut payload = serde_json::to_vec(&line).expect("json");
    payload.push(b'\n');
    Frame::data(7, payload)
}

#[test]
fn a_live_tab_leaves_its_space_before_it_is_killed() {
    let steps = close_steps(&term(LIVE_IN_SPACE));

    assert_eq!(
        steps,
        vec![
            CloseStep::DetachSpace { terminal: "t9".to_string() },
            CloseStep::Kill { terminal: "t9".to_string() },
        ],
        "the space label goes first and the removal waits for the kill"
    );
    assert!(
        !steps.contains(&CloseStep::Remove { terminal: "t9".to_string() }),
        "terminal.rm would be refused while the terminal is live"
    );
}

#[test]
fn a_finished_tab_is_removed_without_a_kill() {
    assert_eq!(
        close_steps(&term(FINISHED_IN_SPACE)),
        vec![
            CloseStep::DetachSpace { terminal: "t9".to_string() },
            CloseStep::Remove { terminal: "t9".to_string() },
        ]
    );
}

#[test]
fn a_tab_outside_a_space_is_only_killed() {
    assert_eq!(
        close_steps(&term(LIVE_WITHOUT_SPACE)),
        vec![CloseStep::Kill { terminal: "t9".to_string() }]
    );
}

#[test]
fn a_removal_is_held_until_the_kill_answers_finished() {
    let mut pending = PendingRemovals::new();
    pending.begin(41, "t9");

    assert!(pending.is_awaiting("t9"));
    assert!(!pending.is_empty());

    assert_eq!(
        settle_frame(&kill_answer(41, "finished"), None, &mut pending),
        vec!["t9".to_string()]
    );
    // The request id is consumed: one kill frees exactly one removal.
    assert_eq!(settle_frame(&kill_answer(41, "finished"), None, &mut pending), Vec::<String>::new());
    assert!(pending.is_awaiting("t9"), "only the `removed` event ends the wait");
}

#[test]
fn a_kill_that_answers_while_still_live_does_not_free_the_removal() {
    let mut pending = PendingRemovals::new();
    pending.begin(42, "t9");

    assert_eq!(settle_frame(&kill_answer(42, "live"), None, &mut pending), Vec::<String>::new());

    // The core finishes it a moment later; that event is what allows the rm.
    assert_eq!(
        settle_frame(&finished_event("t9"), Some(7), &mut pending),
        vec!["t9".to_string()]
    );
}

#[test]
fn a_finished_event_for_another_tab_is_ignored() {
    let mut pending = PendingRemovals::new();
    pending.begin(43, "t9");

    assert_eq!(
        settle_frame(&finished_event("t-other"), Some(7), &mut pending),
        Vec::<String>::new()
    );
}

#[test]
fn forgetting_a_removed_terminal_ends_the_wait() {
    let mut pending = PendingRemovals::new();
    pending.begin(44, "t9");

    pending.forget("t9");

    assert!(!pending.is_awaiting("t9"));
    assert!(pending.is_empty());
    assert_eq!(pending.addresses(), Vec::<String>::new());
    // A late kill answer cannot resurrect it either.
    assert_eq!(settle_frame(&kill_answer(44, "finished"), None, &mut pending), Vec::<String>::new());
}

#[test]
fn frames_that_are_not_about_a_close_change_nothing() {
    let mut pending = PendingRemovals::new();
    pending.begin(45, "t9");

    let unrelated = Frame::new(0, KIND_DATA, b"{\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{}}".to_vec());
    assert_eq!(settle_frame(&unrelated, Some(7), &mut pending), Vec::<String>::new());
    assert!(pending.is_awaiting("t9"));
}
