//! How many columns text occupies on the terminal's cell grid.
//!
//! `str::len()` counts bytes and `chars().count()` counts code points; neither is a
//! column. A CJK glyph or an emoji takes two, and the sidebar and the tab bar are
//! built from exactly those (`📁`, `📂`, `📌`), so measuring them as one column put
//! every border one column off and let the approval button be written over.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Columns `text` occupies, with combining marks counting zero.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Columns a single character occupies: two for CJK and emoji, zero for a combining
/// mark, one for everything else.
pub fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Cut `text` to at most `max` columns, with `…` where it was cut.
///
/// Cutting by code points left the result wider than the room it was given: the
/// caller reserved `max` columns and the text took more.
pub fn truncate(text: &str, max: usize) -> String {
    if display_width(text) <= max {
        return text.to_string();
    }

    let budget = max.saturating_sub(1); // the ellipsis itself takes one column
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let step = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + step > budget {
            break;
        }
        out.push(ch);
        used += step;
    }
    out.push('…');
    out
}
