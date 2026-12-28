//! Native cosmetics for the classic console host.
//!
//! `conhost.exe` draws the window itself: the face, the size of the cells and the
//! frame belong to it, and nothing this client writes to the stream can change any
//! of them. Windows Terminal is the opposite case — it renders the grid inside a
//! window its own settings own, and a client that set the font there would be
//! fighting its own host. So everything here runs only when the host is a classic
//! console, detected by the absence of `WT_SESSION`, and every Win32 call is
//! best-effort: a host that refuses leaves its default in place and the TUI is
//! unchanged.
//!
//! The face is the part that runs by default. The shade is not: `WS_EX_LAYERED`
//! makes GDI drop ClearType for the whole window and tints the glyphs with the
//! background, so a translucent window read washed out next to Alacritty — the
//! frame looked dim, not the background lighter. It survives as an opt-in
//! (`HC_TABS_ALPHA`) for anyone who prefers the tint over the sharpness.
//!
//! The one exception is quick edit, and it is not cosmetic: with
//! `ENABLE_QUICK_EDIT_MODE` set — `HKCU\Console` has it on by default on a classic
//! console — a stray click starts a selection and freezes the output until Esc.
//! `crossterm`'s raw mode does not touch that bit, so it is cleared here and put
//! back on the way out.

use std::sync::OnceLock;

use alacritty_terminal::vte::ansi::Rgb;
use windows_sys::Win32::Foundation::{COLORREF, HANDLE, HWND};
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetConsoleScreenBufferInfoEx, GetConsoleWindow, GetStdHandle, SetConsoleMode,
    SetConsoleScreenBufferInfoEx, SetCurrentConsoleFontEx, CONSOLE_FONT_INFOEX,
    CONSOLE_SCREEN_BUFFER_INFOEX, COORD, ENABLE_EXTENDED_FLAGS, ENABLE_QUICK_EDIT_MODE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::UI::Controls::ShowScrollBar;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetLayeredWindowAttributes, SetWindowLongW, GWL_EXSTYLE, LWA_ALPHA, SB_VERT,
    WS_EX_LAYERED,
};

/// Environment variable that forces the skin on or off.
///
/// Detection is the normal path: a host that says it is Windows Terminal keeps its
/// own skin. This knob exists because the difference can only be judged by eye, and
/// comparing the two behaviours should not need a different launcher.
pub const NATIVE_ENV: &str = "HC_TABS_NATIVE";

/// The host that renders its own window, and therefore leaves the window ours.
const WT_ENV: &str = "WT_SESSION";

/// The face asked of a classic console.
///
/// A classic console can only use the fonts Windows lists for it, and the list is
/// short (Consolas and Lucida Console on a stock machine). `SetCurrentConsoleFontEx`
/// fails silently when the face is not installed, which is exactly the wanted
/// fallback: the console keeps the font the user configured.
pub const FACE_NAME: &str = "JetBrainsMono NF";

/// Cell height for that face, in pixels.
///
/// 17 is the tallest height that still fits the 118x29 grid the measurements used
/// inside a 1080p screen with room for the title bar.
pub const FONT_HEIGHT: i16 = 17;

/// Font weight, `FW_NORMAL`. Passed explicitly because a zeroed field is not "the
/// face's default" for this API: it is weight 0.
const FONT_WEIGHT: u32 = 400;

/// Environment variable that asks for a translucent window, as an alpha byte.
///
/// Unset is the normal case and means no shade at all.
pub const ALPHA_ENV: &str = "HC_TABS_ALPHA";

/// The alpha an opt-in asked for, or `None` for the opaque window.
///
/// The value is an alpha byte, the same scale `SetLayeredWindowAttributes` takes.
/// Both ends of that scale mean "do not shade": 0 would hide the window and 255
/// is what it already is, so a layered window would cost the ClearType for
/// nothing. Anything that is not a byte in that range (a typo, a percentage) is
/// not a shade either — the window stays opaque instead of guessing.
pub fn alpha_from(raw: Option<&str>) -> Option<u8> {
    let alpha = raw?.trim().parse::<u8>().ok()?;
    (1..=254).contains(&alpha).then_some(alpha)
}

/// Whether the native skin belongs to this host.
///
/// `wt_session` is the value of `WT_SESSION` and `raw` the value of
/// [`NATIVE_ENV`]. A knob that says on or off wins; anything else (unset, empty, a
/// typo) leaves the automatic answer, which is "a host that does not claim
/// `WT_SESSION` is a classic console". A variable that is set but empty does not
/// claim the window: shells export empty placeholders all the time.
pub fn native_from(wt_session: Option<&str>, raw: Option<&str>) -> bool {
    match raw.map(str::trim) {
        Some("0") | Some("off") | Some("false") | Some("no") => false,
        Some("1") | Some("on") | Some("true") | Some("yes") => true,
        _ => wt_session.map(|value| value.trim().is_empty()).unwrap_or(true),
    }
}

/// A face name in the fixed 32-unit buffer the font API takes.
///
/// The buffer is NUL-terminated and never filled: a name read past its terminator
/// is read as part of the face, and the call fails with a name that looks correct.
pub fn wide_face(name: &str) -> [u16; 32] {
    let mut face = [0u16; 32];
    for (slot, unit) in face.iter_mut().zip(name.encode_utf16()).take(31) {
        *slot = unit;
    }
    face
}

/// The console input mode with quick edit off.
///
/// The console ignores a change to `ENABLE_QUICK_EDIT_MODE` unless
/// `ENABLE_EXTENDED_FLAGS` is set in the same call, so both bits move together.
pub fn mode_without_quick_edit(mode: u32) -> u32 {
    (mode & !ENABLE_QUICK_EDIT_MODE) | ENABLE_EXTENDED_FLAGS
}

/// The console's own default background, as a `COLORREF`.
///
/// `conhost` paints every pixel it keeps outside the grid — the band under the last
/// row and the strip beside the columns — with its default background, which is
/// palette entry 0 and, on a stock machine, the near-black `#0C0C0C`. No escape
/// reach that area: the cells end at the grid, and the rest is the window's own fill.
/// Moving the entry the fill uses is what makes it match the pane. `COLORREF` is
/// `0x00BBGGRR`, so the bytes go in back to front — a swapped pair is a different
/// colour, not a rounding error.
pub fn default_background(shade: Option<Rgb>) -> Option<COLORREF> {
    shade.map(|rgb| {
        (u32::from(rgb.b) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.r)
    })
}

/// Puts the classic console window and the input mode back on exit.
///
/// Only the input mode is restored: the face and the shade are what the next start
/// would set again, and a console that has already been closed cannot be written.
pub struct Guard {
    /// The input mode this process found, when the console answered.
    original: Option<u32>,
    /// Palette entry 0 as it was, when the shade moved it.
    background: Option<COLORREF>,
    /// Whether this host is a classic console, so the scrollbar it hid is put back.
    classic: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(original) = self.original {
            unsafe {
                SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), original);
            }
        }
        let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if let Some(background) = self.background {
            if let Some(mut info) = read_buffer_info(output) {
                info.ColorTable[0] = background;
                unsafe {
                    SetConsoleScreenBufferInfoEx(output, &info);
                }
            }
        }
        if self.classic {
            let window = unsafe { GetConsoleWindow() };
            if !window.is_null() {
                unsafe {
                    ShowScrollBar(window, SB_VERT, 1);
                }
            }
        }
    }
}

/// Apply the native skin, when this host is the one that owns the window.
///
/// Called once, after raw mode is on: the quick-edit bits are cleared *after*
/// `crossterm` set its own, so the two do not overwrite each other, and the guard
/// is dropped before `crossterm` restores the console.
pub fn apply(shade: Option<Rgb>) -> Guard {
    static CLASSIC: OnceLock<bool> = OnceLock::new();
    let classic = *CLASSIC.get_or_init(|| {
        native_from(
            std::env::var(WT_ENV).ok().as_deref(),
            std::env::var(NATIVE_ENV).ok().as_deref(),
        )
    });

    if !classic {
        return Guard {
            original: None,
            background: None,
            classic: false,
        };
    }

    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let original = clear_quick_edit(input);
    let window = unsafe { GetConsoleWindow() };
    let alpha = alpha_from(std::env::var(ALPHA_ENV).ok().as_deref());
    // A host that paints the grid somewhere else leaves nothing to style: the
    // quick-edit bits are still worth clearing, so only the window work is skipped.
    let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    let background = if window.is_null() {
        None
    } else {
        // The face goes first: it changes the cell size, and the fill that has to
        // match the pane is measured after it.
        set_font();
        let background = install_background(output, shade);
        // The face changes the cell size, and conhost lays the frame out around
        // it; the icon goes after both so it lands on the window that is left.
        let icon = crate::icon::install();
        if !icon {
            crate::log_debug!("hostwin: the window kept its own icon");
        }
        if let Some(alpha) = alpha {
            shade_window(window, alpha);
        }
        background
    };

    crate::log_debug!(
        "hostwin: classic console, face={FACE_NAME} height={FONT_HEIGHT} alpha={alpha:?} \
         quick_edit_cleared={} shade={shade:?}",
        original.is_some()
    );

    Guard {
        original,
        background,
        classic: true,
    }
}

/// Clear quick edit, returning the mode to restore.
///
/// A console that does not answer (no console attached, a pseudoconsole that
/// refuses the call) returns `None` and nothing is restored later.
fn clear_quick_edit(input: HANDLE) -> Option<u32> {
    let mut mode: u32 = 0;
    if unsafe { GetConsoleMode(input, &mut mode) } == 0 {
        return None;
    }
    if mode & ENABLE_QUICK_EDIT_MODE == 0 {
        // Already off: the console's configuration said so, and there is nothing
        // to put back.
        return None;
    }
    unsafe { SetConsoleMode(input, mode_without_quick_edit(mode)) };
    Some(mode)
}

/// Ask the console for the face and the cell height.
///
/// `FontFamily` stays 0 (`FF_DONTCARE`) on purpose: a family the face does not
/// declare makes the call fail, and the face itself already says it is monospaced.
fn set_font() {
    let info = CONSOLE_FONT_INFOEX {
        cbSize: std::mem::size_of::<CONSOLE_FONT_INFOEX>() as u32,
        nFont: 0,
        dwFontSize: COORD {
            X: 0,
            Y: FONT_HEIGHT,
        },
        FontFamily: 0,
        FontWeight: FONT_WEIGHT,
        FaceName: wide_face(FACE_NAME),
    };
    unsafe {
        SetCurrentConsoleFontEx(GetStdHandle(STD_OUTPUT_HANDLE), 0, &info);
    }
}

/// Shade the window behind its cells, at the alpha the opt-in asked for.
///
/// The window belongs to `conhost`, so the style is written from here; a window
/// that refuses the style keeps its solid background and the frame is still exact.
/// This only runs when [`alpha_from`] returned a value: the layered style itself is
/// what costs the window its ClearType.
fn shade_window(window: HWND, alpha: u8) {
    if window.is_null() {
        return;
    }
    unsafe {
        let style = GetWindowLongW(window, GWL_EXSTYLE);
        SetWindowLongW(window, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
        SetLayeredWindowAttributes(window, 0, alpha, LWA_ALPHA);
    }
}

/// Read the console's buffer info, with the size field the API requires.
fn read_buffer_info(output: HANDLE) -> Option<CONSOLE_SCREEN_BUFFER_INFOEX> {
    let mut info: CONSOLE_SCREEN_BUFFER_INFOEX = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<CONSOLE_SCREEN_BUFFER_INFOEX>() as u32;
    (unsafe { GetConsoleScreenBufferInfoEx(output, &mut info) } != 0).then_some(info)
}

/// Move palette entry 0 to the pane's shade, returning the colour to put back.
fn install_background(output: HANDLE, shade: Option<Rgb>) -> Option<COLORREF> {
    let color = default_background(shade)?;
    let mut info = read_buffer_info(output)?;
    let original = info.ColorTable[0];
    if original == color {
        return None;
    }
    info.ColorTable[0] = color;
    (unsafe { SetConsoleScreenBufferInfoEx(output, &info) } != 0).then_some(original)
}

/// Hide the console's own scrollbar.
///
/// The strip is a window control, not part of the grid: no escape and no buffer size
/// reaches it. Cutting the screen buffer to the window was the first attempt and it
/// changed nothing — with the client in the alternate screen the buffer it reports is
/// already window-sized — so the bar itself is hidden.
///
/// It has to run *after* the font and the first size read: `conhost` lays the window
/// out when the face changes and shows the bar again, which is also why a resize puts
/// it back. Called once at startup and once per resize, the strip stays gone without
/// polling anything.
pub fn hide_scrollbar() -> bool {
    let window = unsafe { GetConsoleWindow() };
    if window.is_null() {
        return false;
    }
    unsafe { ShowScrollBar(window, SB_VERT, 0) != 0 }
}
