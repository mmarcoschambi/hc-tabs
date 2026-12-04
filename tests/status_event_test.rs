//! The `status` event payload, as the core actually sends it.
//!
//! Reported defect: no agent ever raised a notification. The event arrived, but
//! this client deserialized it as a bare `Status`, and the core wraps it with
//! its own bookkeeping, so every event failed with "missing field `state`" and
//! was dropped in silence — only a finished process ever produced a toast.

use hc_tabs::protocol::types::{Status, StatusEvent};

/// Copied verbatim from `hc-tabs.log` (`status event for t2r did not parse`).
const DONE_FROM_AGY: &str = r#"{
  "records": {},
  "reported": true,
  "status": {
    "app": "antigravity",
    "msg": "Validé el commit y el CI en vivo (solo lectura). **Aprobado.**",
    "state": "done"
  }
}"#;

const WORKING_FROM_PI: &str = r#"{
  "records": {},
  "reported": true,
  "status": { "app": "pi", "state": "working" }
}"#;

#[test]
fn the_wrapped_event_carries_the_reported_status() {
    let event: StatusEvent = serde_json::from_str(DONE_FROM_AGY).expect("the core's wrapper");
    let status = event.status.expect("a reported status");

    assert_eq!(status.state, "done");
    assert_eq!(status.app.as_deref(), Some("antigravity"));
    assert!(status
        .msg
        .as_deref()
        .expect("the message a toast shows")
        .contains("Aprobado"));
    assert!(event.reported, "the flag says the program reported at all");
}

/// The shape that used to be assumed, and the reason nothing ever notified.
#[test]
fn the_payload_is_not_a_bare_status() {
    assert!(
        serde_json::from_str::<Status>(WORKING_FROM_PI).is_err(),
        "reading the payload as a bare status is what failed on every event"
    );

    let event: StatusEvent = serde_json::from_str(WORKING_FROM_PI).expect("wrapper");
    assert_eq!(event.status.map(|s| s.state), Some("working".to_string()));
}

#[test]
fn an_event_without_a_reported_status_is_not_a_status_change() {
    let event: StatusEvent =
        serde_json::from_str(r#"{"records":{},"reported":false}"#).expect("wrapper");
    assert!(event.status.is_none());
    assert!(!event.reported);
}
