//! One cursor shape, whatever a pane asks for.
//!
//! A program inside a pane can ask the terminal for any shape it likes
//! (`DECSCUSR`, `CSI Ps SP q`), but its escapes stop at this client: the client is
//! the only writer on the real console, and it draws the cursor by positioning the
//! host's own. So the shape is a choice, not a relay — and choosing it here is what
//! makes every pane, and every program inside one, look the same.

/// Environment variable that picks the shape.
pub const SHAPE_ENV: &str = "HC_TABS_CURSOR";

/// A thin, blinking bar: the shape a client asks for when the variable says
/// nothing, because one cursor for every surface is the whole point.
pub const DEFAULT_SHAPE: &str = "\x1b[5 q";

/// The shape the host had before this client touched it, asked for on the way out:
/// a console that keeps the bar after the window closes is a console the client
/// broke.
pub const RESET_SHAPE: &str = "\x1b[0 q";

/// The DECSCUSR sequence a name stands for, or `None` to leave the host's shape.
///
/// `None` is reserved for the names that ask for it — `default`, `off`, `host` —
/// and never for a word this function does not know: a typo falling back to the
/// console's own cursor is the very thing the variable exists to stop, so an
/// unknown value keeps the bar rather than handing the shape back.
pub fn shape_from(raw: Option<&str>) -> Option<&'static str> {
    let Some(name) = raw.map(str::trim).filter(|name| !name.is_empty()) else {
        return Some(DEFAULT_SHAPE);
    };
    Some(match name.to_ascii_lowercase().as_str() {
        "bar" | "beam" => "\x1b[5 q",
        "steady-bar" | "steady-beam" => "\x1b[6 q",
        "block" => "\x1b[1 q",
        "steady-block" => "\x1b[2 q",
        "underline" => "\x1b[3 q",
        "steady-underline" => "\x1b[4 q",
        "default" | "off" | "host" => return None,
        _ => DEFAULT_SHAPE,
    })
}
