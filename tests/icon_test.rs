//! Which picture the window icon uses, at every size Windows asks for.
//!
//! The `.ico` is a family, not a bitmap: Windows picks an entry per context, and a
//! file that is missing the size it wants gets scaled — which is how an icon ends
//! up grey and soft in the title bar. The parsing is pure so it can be tested
//! without a window; the call that paints the frame is not exercised here.

use hc_tabs::icon;

/// Build an ICO in memory: a header and one 4-byte blob per size.
fn synthetic(entries: &[(u16, u8)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // 1 = icon
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * entries.len() as u32;
    for (size, _) in entries {
        out.push(if *size >= 256 { 0 } else { *size as u8 });
        out.push(if *size >= 256 { 0 } else { *size as u8 });
        out.push(0); // palette
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&4u32.to_le_bytes()); // bytes of image
        out.extend_from_slice(&offset.to_le_bytes());
        offset += 4;
    }
    for (_, fill) in entries {
        out.extend_from_slice(&[*fill; 4]);
    }
    out
}

/// The shipped asset has to cover the sizes a console window actually asks for:
/// 16 for the title bar, 32 for the taskbar and alt-tab, 256 for Explorer.
#[test]
fn the_mark_carries_the_sizes_windows_asks_for() {
    let sizes = icon::sizes(icon::MARK);
    for wanted in [16u16, 20, 24, 32, 48, 256] {
        assert!(sizes.contains(&wanted), "the asset is missing {} px: {:?}", wanted, sizes);
    }
    assert!(sizes.len() >= 8, "an icon family, not one picture: {:?}", sizes);
}

/// A family that has the exact size hands it over untouched: this is the whole
/// reason the entries are generated per size instead of scaled from one master.
#[test]
fn the_entry_for_a_size_is_the_exact_one() {
    let ico = synthetic(&[(16, 0x11), (48, 0x33)]);
    assert_eq!(icon::icon_image(&ico, 16), Some(&[0x11u8; 4][..]));
    assert_eq!(icon::icon_image(&ico, 48), Some(&[0x33u8; 4][..]));
}

/// No 20 px entry, so the next one up is used: scaling *down* a bigger entry keeps
/// the strokes, scaling up a 16 reads as mush.
#[test]
fn a_size_without_an_entry_takes_the_next_one_up() {
    let ico = synthetic(&[(16, 0x11), (48, 0x33)]);
    assert_eq!(icon::icon_image(&ico, 20), Some(&[0x33u8; 4][..]));
}

/// Asking for more than the family has falls back to the largest it carries.
#[test]
fn a_size_beyond_the_family_takes_the_largest() {
    let ico = synthetic(&[(16, 0x11), (48, 0x33)]);
    assert_eq!(icon::icon_image(&ico, 256), Some(&[0x33u8; 4][..]));
}

/// A truncated file, a PNG and an empty slice all end up here: the skin is
/// best-effort, so a broken asset leaves the host's icon in place instead of
/// panicking on the startup path.
#[test]
fn a_foreign_or_truncated_file_returns_nothing() {
    assert_eq!(icon::icon_image(&[], 16), None);
    assert_eq!(icon::icon_image(b"not an icon at all", 16), None);
    assert!(icon::sizes(b"not an icon at all").is_empty());

    let mut ico = synthetic(&[(16, 0x11)]);
    ico.truncate(8);
    assert_eq!(icon::icon_image(&ico, 16), None);

    let mut past_end = synthetic(&[(16, 0x11)]);
    let offset_at = 6 + 12;
    past_end[offset_at..offset_at + 4].copy_from_slice(&9999u32.to_le_bytes());
    assert_eq!(icon::icon_image(&past_end, 16), None);
}

/// 256 is stored as zero in the directory, so a naive reader reports a 0 px entry
/// and then picks it for every request.
#[test]
fn a_256_entry_is_read_as_256_not_zero() {
    let ico = synthetic(&[(16, 0x11), (256, 0x77)]);
    assert_eq!(icon::sizes(&ico), vec![16, 256]);
    assert_eq!(icon::icon_image(&ico, 256), Some(&[0x77u8; 4][..]));
}
