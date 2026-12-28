//! The icon the classic console window wears.
//!
//! `conhost.exe` owns the frame, so the client cannot put an icon in the title bar
//! through any console API: it has to send the window its own. `WM_SETICON` is
//! that message, and it takes an `HICON`, not a file — so the family is embedded in
//! the binary (`scripts/icon/build_icon.py` generates it) and the entry that
//! matches each context is turned into an icon handle here.
//!
//! Measured, not assumed: a console window does take the message (the title bar
//! repaints with the new icon and `WM_GETICON` returns the handle), and the taskbar
//! button does *not* follow — Windows 11 asks the process for its icon when the
//! button is created and never re-reads the window. That is why the shell entries
//! (`.lnk`, the `.exe` in Explorer) carry the same asset: they are the places the
//! taskbar and the menus read from.
//!
//! Everything here is best-effort like the rest of the skin: an asset that does not
//! parse or a window that refuses the message leaves the host's icon in place.

use windows_sys::Win32::System::Console::GetConsoleWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, SendMessageW, SM_CXICON, SM_CXSMICON, WM_SETICON,
};

/// The icon family, generated from `scripts/icon/hc-tabs-mark.svg`.
pub const MARK: &[u8] = include_bytes!("../assets/hc-tabs.ico");

/// `ICON_SMALL` and `ICON_BIG`, the two slots a window carries.
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;

/// The directory entry says "1 = icon", and a file that says anything else is not
/// one worth parsing.
const KIND_ICON: u16 = 1;

/// `0x00030000`: the icon format version `CreateIconFromResourceEx` documents.
const RESOURCE_VERSION: u32 = 0x0003_0000;

/// Every size the file carries, in the order it stores them.
///
/// Exposed so the asset can be checked as a family: an icon missing the size the
/// host asks for is scaled, and a scaled icon is the soft one.
pub fn sizes(ico: &[u8]) -> Vec<u16> {
    match entries(ico) {
        Some(list) => list.iter().map(|(size, _)| *size).collect(),
        None => Vec::new(),
    }
}

/// The image to hand Windows for `want` pixels.
///
/// The exact entry wins. Without one, the next size up is used: scaling a large
/// entry down keeps the strokes, while scaling a 16 up is what turns an icon into a
/// smudge. A request bigger than the whole family takes the largest entry.
pub fn icon_image(ico: &[u8], want: u16) -> Option<&[u8]> {
    let list = entries(ico)?;
    let mut above: Option<(u16, &[u8])> = None;
    let mut largest: Option<(u16, &[u8])> = None;
    for (size, image) in list {
        if size == want {
            return Some(image);
        }
        if size > want && above.map(|(best, _)| size < best).unwrap_or(true) {
            above = Some((size, image));
        }
        if largest.map(|(best, _)| size > best).unwrap_or(true) {
            largest = Some((size, image));
        }
    }
    above.or(largest).map(|(_, image)| image)
}

/// The directory entries: size and image bytes, borrowed from the file.
///
/// Every read is checked, because this runs on the startup path: a truncated asset
/// has to return `None`, never panic.
fn entries(ico: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let header = ico.get(..6)?;
    let reserved = u16::from_le_bytes([header[0], header[1]]);
    let kind = u16::from_le_bytes([header[2], header[3]]);
    if reserved != 0 || kind != KIND_ICON {
        return None;
    }
    let count = u16::from_le_bytes([header[4], header[5]]) as usize;
    if count == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let base = 6 + index * 16;
        let head = ico.get(base..base + 16)?;
        // A width of zero is how the directory spells 256.
        let size = if head[0] == 0 { 256 } else { u16::from(head[0]) };
        let bytes = u32::from_le_bytes(head[8..12].try_into().ok()?) as usize;
        let offset = u32::from_le_bytes(head[12..16].try_into().ok()?) as usize;
        let image = ico.get(offset..offset.checked_add(bytes)?)?;
        if image.is_empty() {
            return None;
        }
        out.push((size, image));
    }
    Some(out)
}

/// Put [`MARK`] on the console window, returning whether anything was applied.
///
/// The sizes are the ones the desktop reports instead of fixed 16 and 32: on a
/// scaled display they are 20 and 40, and asking for 16 there means Windows scales
/// the copy it was given. Icons are never destroyed: this process exits long before
/// the handle count of two matters, and a window that closed under us cannot be
/// freed safely.
pub fn install() -> bool {
    let window = unsafe { GetConsoleWindow() };
    if window.is_null() {
        return false;
    }
    let small = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u16;
    let big = unsafe { GetSystemMetrics(SM_CXICON) }.max(32) as u16;
    let mut applied = false;
    for (slot, size) in [(ICON_SMALL, small), (ICON_BIG, big)] {
        let Some(image) = icon_image(MARK, size) else {
            continue;
        };
        let handle = unsafe {
            CreateIconFromResourceEx(
                image.as_ptr(),
                image.len() as u32,
                1,
                RESOURCE_VERSION,
                i32::from(size),
                i32::from(size),
                0,
            )
        };
        if handle.is_null() {
            continue;
        }
        unsafe {
            SendMessageW(window, WM_SETICON, slot, handle as isize);
        }
        applied = true;
    }
    applied
}
