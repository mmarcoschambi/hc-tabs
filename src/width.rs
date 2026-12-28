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
///
/// Control characters have no glyph width of their own; they count one here because
/// `UnicodeWidthStr::width` counts them one, and the two measures have to agree or a
/// truncation adds up differently from the width the caller reserved.
pub fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(1)
}

/// Cut `text` to at most `max` columns, with `…` where it was cut.
///
/// Cutting by code points left the result wider than the room it was given: the
/// caller reserved `max` columns and the text took more.
pub fn truncate(text: &str, max: usize) -> String {
    if display_width(text) <= max {
        return text.to_string();
    }

    if max == 0 {
        // Not even the ellipsis fits: an empty string is the only honest answer, and
        // it is the difference between "cut to n columns" and "cut to n or one more".
        return String::new();
    }

    let budget = max - 1; // the ellipsis itself takes one column
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let step = char_width(ch);
        if used + step > budget {
            break;
        }
        out.push(ch);
        used += step;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The per-character measure and the string measure have to be the same number,
    /// or truncating to n columns can produce text wider than n.
    #[test]
    fn char_width_sums_to_display_width() {
        for text in ["plain", "日本語", "📁 src", "e\u{301}", "a\u{0}b", "tab\there", "\u{7f}"] {
            let sum: usize = text.chars().map(char_width).sum();
            assert_eq!(sum, display_width(text), "{text:?}");
        }
    }
}
