//! What the panes and the pipe report, turned into decisions the loop can act on.
//!
//! The `VtEvent` arm of the main loop did three things inline: build the frame a pane
//! asked for, decide whether the bell rings here, and apply a new title. The first and
//! the third are pure answers over the pool and the terminal list, so they live here
//! where a test can ask them without a stream.

use crate::panes::PanePool;
use crate::protocol::frame::{Frame, KIND_AUTOMATIC_INPUT, KIND_DATA};
use crate::protocol::types::Terminal;

/// The reply a pane asked for, if it still has a stream to send it on.
///
/// A program's answer to the terminal (a cursor report, a device attribute) goes back as
/// `automatic_input` only when the core said it understands that kind; otherwise it
/// travels as ordinary input. Sending the wrong kind to a core that does not know it
/// would drop the reply.
pub fn automatic_reply(pool: &PanePool, address: &str, payload: Vec<u8>) -> Option<Frame> {
    let pane = pool.get(address)?;
    let channel = pane.channel?;
    let kind = if pane.automatic_input {
        KIND_AUTOMATIC_INPUT
    } else {
        KIND_DATA
    };
    Some(Frame::new(channel, kind, payload))
}

/// Record the title a pane reported, and say whether it landed on a live terminal.
///
/// The answer is what tells the loop to repaint the tab bar: a title for a tab that is
/// gone (its close raced the event) changes nothing.
pub fn apply_title(terminals: &mut [Terminal], address: &str, title: String) -> bool {
    match terminals.iter_mut().find(|term| term.address == address) {
        Some(term) => {
            term.title = title;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    use serde_json::json;

    use crate::vt::VtEvent;

    fn pool_with(automatic_input: bool) -> PanePool {
        let (tx, rx) = channel::<VtEvent>();
        std::mem::forget(rx);
        let mut pool = PanePool::new();
        pool.insert("t1", 20, 4, &tx);
        pool.bind_channel("t1", 7, 20, 4);
        if let Some(pane) = pool.get_mut("t1") {
            pane.automatic_input = automatic_input;
        }
        pool
    }

    fn term(address: &str, title: &str) -> Terminal {
        serde_json::from_value(json!({
            "address": address, "title": title, "state": "live",
            "labels": {}, "cwd": "C:/dev/work",
        }))
        .expect("terminal json")
    }

    #[test]
    fn a_reply_carries_the_kind_the_core_understands() {
        let pool = pool_with(true);
        let frame = automatic_reply(&pool, "t1", b"\x1b[6n".to_vec()).expect("a frame");
        assert_eq!(frame.channel, 7);
        assert_eq!(frame.kind, KIND_AUTOMATIC_INPUT);
        assert_eq!(frame.payload, b"\x1b[6n");

        let pool = pool_with(false);
        let frame = automatic_reply(&pool, "t1", b"x".to_vec()).expect("a frame");
        assert_eq!(
            frame.kind, KIND_DATA,
            "a core without automatic_input gets ordinary input"
        );
    }

    #[test]
    fn a_reply_for_a_pane_with_no_stream_is_dropped() {
        let (tx, rx) = channel::<VtEvent>();
        std::mem::forget(rx);
        let mut pool = PanePool::new();
        pool.insert("t1", 20, 4, &tx);

        assert!(automatic_reply(&pool, "t1", b"x".to_vec()).is_none());
        assert!(automatic_reply(&pool, "gone", b"x".to_vec()).is_none());
    }

    #[test]
    fn a_title_lands_on_the_tab_that_reported_it() {
        let mut terminals = vec![term("t1", "pi"), term("t2", "opencode")];

        assert!(apply_title(&mut terminals, "t2", "opencode - work".to_string()));
        assert_eq!(terminals[1].title, "opencode - work");
        assert_eq!(terminals[0].title, "pi", "the other tab is untouched");

        assert!(
            !apply_title(&mut terminals, "gone", "x".to_string()),
            "a title for a tab that is gone asks for no repaint"
        );
    }
}
