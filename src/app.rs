//! The state one hc-tabs window keeps while it runs.
//!
//! `fn main` held it in forty loose locals, so a function that touched the space also
//! had to be told about everything else. The state moves here one verified batch at a
//! time; this first one is what never changes after the process starts: the flags and
//! what the handshake negotiated.

use crate::render::TabBarPosition;

pub struct App {
    /// Where the tab bar is drawn. Fixed by `--bottom`.
    pub tab_position: TabBarPosition,
    /// The space this window shows, when it was started with `--space`.
    ///
    /// A client without one lists every space, which is why publishing a space
    /// document from it would delete the others.
    pub space: Option<String>,
    /// Whether the core accepts `automatic_input`, as the handshake reported.
    ///
    /// A reply the program in the pane asked for goes out as that kind only when the
    /// core understands it; otherwise it travels as ordinary input.
    pub automatic_input: bool,
}

impl App {
    pub fn new(tab_position: TabBarPosition, space: Option<String>, automatic_input: bool) -> Self {
        Self {
            tab_position,
            space,
            automatic_input,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flags_and_the_handshake_land_where_the_loop_reads_them() {
        let app = App::new(TabBarPosition::Bottom, Some("work".to_string()), true);

        assert_eq!(app.tab_position, TabBarPosition::Bottom);
        assert_eq!(app.space.as_deref(), Some("work"));
        assert!(app.automatic_input);

        let app = App::new(TabBarPosition::Top, None, false);
        assert_eq!(app.tab_position, TabBarPosition::Top);
        assert_eq!(app.space, None, "no --space means every space");
        assert!(!app.automatic_input);
    }
}
