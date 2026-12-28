//! The chrome's glyph table, and the console-safe set behind `HC_TABS_ASCII`.
//!
//! A classic console may only use the fonts Windows lists for it — Consolas and
//! Lucida Console on this machine. Neither carries emoji, so every icon the bar and
//! the sidebar draw came out as an empty box there. The ASCII table has to fit in one
//! column per glyph, because the tab width and the sidebar header are measured from
//! those same strings: a two column replacement would push every card one column right.

use hc_tabs::glyphs::{ascii_from, table, Glyphs, ASCII, UNICODE};
use hc_tabs::render::{icon_columns, sidebar_header_width_with};
use hc_tabs::width::display_width;

#[test]
fn the_ascii_table_never_leaves_ascii_or_its_column() {
    for glyph in ASCII.all() {
        assert!(
            glyph.is_ascii(),
            "{glyph:?} is not ASCII, so a console font without it draws a box"
        );
        assert_eq!(
            display_width(glyph),
            1,
            "{glyph:?} must be one column wide, or every measured layout shifts"
        );
    }
}

#[test]
fn the_unicode_table_keeps_the_glyphs_that_were_drawn_before() {
    assert_eq!(UNICODE.folder_closed, "📁");
    assert_eq!(UNICODE.folder_open, "📂");
    assert_eq!(UNICODE.pin, "📌");
    assert_eq!(UNICODE.search, "🔍");
    assert_eq!(UNICODE.crash, "💥");
    assert_eq!(UNICODE.spark, "✦");
    assert_eq!(UNICODE.option, "⌥");
    assert_eq!(UNICODE.pi, "π");
    assert_eq!(UNICODE.prompt, "❯");
    assert_eq!(UNICODE.error, "✖");
    assert_eq!(UNICODE.pencil, "✎");
}

#[test]
fn the_ascii_table_keeps_the_icons_apart() {
    let all = ASCII.all();
    let mut seen: Vec<&str> = Vec::new();
    for glyph in all {
        assert!(!seen.contains(&glyph), "{glyph:?} is used for two different icons");
        seen.push(glyph);
    }
}

#[test]
fn only_a_one_turns_the_ascii_set_on() {
    assert!(!ascii_from(None));
    assert!(ascii_from(Some("1")));
    assert!(ascii_from(Some(" 1 ")));
    assert!(!ascii_from(Some("0")));
    assert!(!ascii_from(Some("")));
    assert!(!ascii_from(Some("true")));
    assert!(!ascii_from(Some("yes")));
    assert!(!ascii_from(Some("2")));
}

#[test]
fn the_switch_picks_the_matching_table() {
    assert!(std::ptr::eq(table(true), &ASCII));
    assert!(std::ptr::eq(table(false), &UNICODE));
}

#[test]
fn the_sidebar_header_counts_the_icon_it_draws() {
    // icon + space + name + space + pin
    assert_eq!(
        sidebar_header_width_with(&ASCII, "src", true, false),
        1 + 1 + 3 + 1 + 1
    );
    assert_eq!(
        sidebar_header_width_with(&UNICODE, "src", true, false),
        2 + 1 + 3 + 1 + 2
    );
    assert_eq!(
        sidebar_header_width_with(&ASCII, "src", false, false),
        display_width(&format!("{} src", ASCII.folder_closed))
    );
}

#[test]
fn a_two_column_crash_icon_widens_the_tab_and_a_one_column_one_does_not() {
    assert_eq!(icon_columns(&UNICODE, true), 2);
    assert_eq!(icon_columns(&ASCII, true), 1);
    assert_eq!(icon_columns(&ASCII, false), 1);
    assert_eq!(icon_columns(&UNICODE, false), 1);
}

fn _assert_glyphs_is_exported(_: &Glyphs) {}

#[test]
fn every_non_alert_icon_is_one_column_even_in_the_unicode_table() {
    // `icon_columns` answers a hardcoded 1 for a tab that is not alerting, so every
    // icon a card can show in that state has to fit in one column, or the card is
    // drawn wider than the layout that placed it.
    for glyph in [
        UNICODE.spark,
        UNICODE.option,
        UNICODE.pi,
        UNICODE.prompt,
        UNICODE.error,
    ] {
        assert_eq!(
            display_width(glyph),
            1,
            "{glyph:?} would make a card wider than the layout that placed it"
        );
    }
}
