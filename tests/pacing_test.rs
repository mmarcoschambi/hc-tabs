//! The two numbers that decide when a frame is painted.
//!
//! The primary screen used to be painted on a slower profile than the alternate
//! screen. These tests pin the replacement: one profile for both, and the same
//! window that ends a burst.

use std::time::Duration;

use hc_tabs::pacing;

/// A pane with content on screen — the primary screen and the alternate screen
/// alike — is painted 4 ms after it goes quiet.
#[test]
fn a_streaming_pane_is_painted_after_four_milliseconds_of_silence() {
    assert_eq!(pacing::for_pane(false).silence, Duration::from_millis(4));
}

/// Under a stream that never stops, the frame interval is 16 ms: 62 frames per
/// second, which the console host sustained without a missed deadline.
#[test]
fn a_streaming_pane_is_never_slower_than_sixteen_milliseconds_per_frame() {
    let stream = pacing::for_pane(false);
    assert_eq!(stream, pacing::STREAMING);
    assert_eq!(stream.frame_interval(), Duration::from_millis(16));
    assert!(
        1000 / stream.frame_interval().as_millis() >= 60,
        "the ceiling has to reach 60 frames per second: {} ms",
        stream.frame_interval().as_millis()
    );
}

/// The first paint is the one case that still waits longer: it is holding a
/// half-drawn replay, not a frame the user asked for.
#[test]
fn the_first_paint_waits_longer_than_a_streaming_one() {
    let first = pacing::for_pane(true);
    assert_eq!(first, pacing::FIRST_PAINT);
    assert_eq!(first.silence, Duration::from_millis(30));
    assert_eq!(first.burst, Duration::from_millis(150));
    assert!(first.silence > pacing::for_pane(false).silence);
}

/// A ceiling below the silence window would paint before any silence could be
/// observed, which turns every burst into one frame per write.
#[test]
fn the_ceiling_never_ends_a_burst_before_the_silence_could() {
    for pacing in [pacing::STREAMING, pacing::FIRST_PAINT] {
        assert!(
            pacing.burst >= pacing.silence,
            "ceiling {} ms is under the silence {} ms",
            pacing.burst.as_millis(),
            pacing.silence.as_millis()
        );
    }
}

/// An empty profile would spin the loop: the wait between iterations is computed
/// from these two values, and zero means "do not sleep at all".
#[test]
fn neither_deadline_is_zero() {
    for profile in [pacing::STREAMING, pacing::FIRST_PAINT] {
        assert!(profile.silence > Duration::ZERO);
        assert!(profile.burst > Duration::ZERO);
    }
}
