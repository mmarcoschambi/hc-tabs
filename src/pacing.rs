//! Frame pacing: how long a burst of output is coalesced before it is painted.
//!
//! A pane that writes to the screen once per byte would cost one frame per byte, so
//! the loop waits for the stream to go quiet and then paints what arrived. Two
//! numbers decide when: the silence that ends a burst, and the ceiling that ends it
//! even while the stream keeps writing. Under a stream that never stops the ceiling
//! *is* the frame rate.
//!
//! The ceiling used to depend on which screen the pane was on: 16 ms for the
//! alternate screen (nvim, opencode, agy repaint on every input) and 32 ms for the
//! primary screen, on the theory that a classic console could not keep up with 60
//! frames of scrolling text. Measured on `conhost.exe` at 118x29 with a 43.6 KB
//! frame, 32 / 20 and 16 ms all lost **zero** deadlines and cost 3-4 % of one core,
//! because the console parses bytes and the pipeline never back-pressures the
//! writer. The slower primary profile bought nothing and cost a keystroke its echo,
//! so both screens share the fluid one.

use std::time::Duration;

/// When a burst of output is painted, as two deadlines that both end it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pacing {
    /// Paint once the pane has been quiet this long. This is the normal path: a
    /// program that stopped writing has finished the thing it was drawing.
    pub silence: Duration,
    /// Paint anyway after this long with the pane still writing. Under a stream
    /// this is the frame interval, so it is the number that becomes the frame rate.
    pub burst: Duration,
}

impl Pacing {
    /// The interval between two frames of a stream that never stops.
    pub fn frame_interval(&self) -> Duration {
        self.burst
    }
}

/// A pane that has not painted yet.
///
/// The core replays a pane on attach, in chunks with gaps (measured: 10.6 / 17.4 /
/// 149 / 2 ms), so painting on the first silence showed pi's half-drawn layout. The
/// window sits above those gaps and the ceiling bounds the wait for a chatty pane.
pub const FIRST_PAINT: Pacing = Pacing {
    silence: Duration::from_millis(30),
    burst: Duration::from_millis(150),
};

/// A pane with a frame on screen: 4 ms of silence, 16 ms at most.
///
/// 4 ms is under the smallest gap measured between chunks of a live pane, so an
/// echo is painted as soon as the program is done with it. 16 ms is 62 frames per
/// second, which the console host sustained without losing a deadline.
pub const STREAMING: Pacing = Pacing {
    silence: Duration::from_millis(4),
    burst: Duration::from_millis(16),
};

/// The pacing for the pane in front.
pub fn for_pane(first_paint: bool) -> Pacing {
    if first_paint {
        FIRST_PAINT
    } else {
        STREAMING
    }
}
