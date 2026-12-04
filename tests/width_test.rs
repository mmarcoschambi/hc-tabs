//! Layout is measured in columns, and three places measured something else.
//!
//! `approve::layout` counted code points, so a question with a CJK glyph or an emoji
//! was laid out wider than it is and was written over the approval button; the
//! sidebar header counted bytes for the directory name and a fixed two columns for the
//! pin, so the `│` border drifted; and the tab bar reserved three columns for a button
//! that occupies four, so the last of them fell off the edge of the bar.

use hc_tabs::approve::layout;
use hc_tabs::render::{new_tab_fits, push_truncated, sidebar_header_width};
use hc_tabs::width::{display_width, truncate};

#[test]
fn a_column_is_not_a_byte_and_not_a_code_point() {
    assert_eq!(display_width("plain"), 5);
    assert_eq!(display_width("日本語"), 6, "each CJK glyph takes two columns");
    assert_eq!(display_width("📁 src"), 6, "the folder icon takes two columns");
    // A combining mark rides on the previous glyph instead of taking a column.
    assert_eq!(display_width("e\u{301}"), 1);
}

#[test]
fn truncation_never_exceeds_the_columns_it_was_given() {
    let cut = truncate("日本語のディレクトリ", 7);
    assert!(
        display_width(&cut) <= 7,
        "cut to 7 columns, got {}: {cut:?}",
        display_width(&cut)
    );
    assert!(cut.ends_with('…'));

    // Short enough stays untouched.
    assert_eq!(truncate("abc", 5), "abc");
}

#[test]
fn a_wide_question_ends_where_the_button_starts() {
    // The button is right-aligned and never moves; the question takes whatever is
    // left. With a wide question laid out by code points it ran into the button.
    let question = "日本語のエージェントが承認を待っていますか";
    let hint = layout(0, 60, question).expect("the bar is wide enough");

    let written = hint.first_col + display_width(&hint.text);
    assert_eq!(
        written, hint.button_start,
        "the question must stop exactly where the button starts, not run over it"
    );
}

#[test]
fn the_new_tab_button_reserves_the_columns_it_writes() {
    // " + " is three columns and the gap after it is one more.
    assert!(new_tab_fits(16, 20), "16 + 4 columns fit in 20");
    assert!(
        !new_tab_fits(17, 20),
        "17 leaves three columns, and the button needs four"
    );
}

#[test]
fn the_sidebar_header_measures_its_text_and_not_its_escapes() {
    // The focus tag carries SGR codes. Measuring the rendered string counted
    // `\x1b[36m` and `\x1b[0m` as seven visible glyphs and pulled the border left.
    assert_eq!(sidebar_header_width("src", false, false), display_width("📁 src"));
    assert_eq!(sidebar_header_width("src", false, true), display_width("📁 src [F]"));
    assert_eq!(sidebar_header_width("src", true, false), display_width("📁 src 📌"));
    assert_eq!(
        sidebar_header_width("日本語", true, true),
        display_width("📁 日本語 📌 [F]")
    );

    let rendered = "📁 src \x1b[36m[F]\x1b[0m";
    assert!(
        display_width(rendered) > sidebar_header_width("src", false, true),
        "the rendered string is not a measure: escapes take no columns"
    );
}

#[test]
fn a_folder_row_counts_its_icon_as_two_columns() {
    let mut row = String::new();
    let used = push_truncated(&mut row, "📂 documents", 0, 10);
    assert_eq!(used, display_width(&row), "the count must be the columns used");

    // Four columns hold the two-column icon, the space and one letter. Counting one
    // column per character let a second letter through and pushed the border right.
    let mut narrow = String::new();
    push_truncated(&mut narrow, "📂 abc", 0, 4);
    assert_eq!(narrow, "📂 a");
    assert_eq!(display_width(&narrow), 4);
}
