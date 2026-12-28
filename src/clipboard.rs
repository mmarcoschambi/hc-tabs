pub fn copy_to_clipboard(text: &str) {
    if text.is_empty() {
        return;
    }
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    let wide: Vec<u16> = OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let bytes_len = wide.len() * 2;

    unsafe {
        if OpenClipboard(0 as HWND) == 0 {
            return;
        }
        EmptyClipboard();
        let h_global = GlobalAlloc(GMEM_MOVEABLE, bytes_len);
        if !h_global.is_null() {
            let ptr = GlobalLock(h_global) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                GlobalUnlock(h_global);
                SetClipboardData(13, h_global); // 13 = CF_UNICODETEXT
            }
        }
        CloseClipboard();
    }
}

pub fn get_clipboard_text() -> Option<String> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    unsafe {
        if OpenClipboard(0 as HWND) == 0 {
            return None;
        }
        let h_data = GetClipboardData(13); // 13 = CF_UNICODETEXT
        if h_data.is_null() {
            CloseClipboard();
            return None;
        }
        let ptr = GlobalLock(h_data) as *const u16;
        if ptr.is_null() {
            CloseClipboard();
            return None;
        }
        let mut len = 0;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let s = String::from_utf16_lossy(slice);
        GlobalUnlock(h_data);
        CloseClipboard();
        Some(s)
    }
}

pub fn get_clipboard_image_path() -> Option<String> {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    #[repr(C)]
    struct GdiplusStartupInput {
        gdiplus_version: u32,
        debug_event_callback: usize,
        suppress_background_thread: i32,
        suppress_external_codecs: i32,
    }

    type GdiplusStartupFn = unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
    type GdiplusShutdownFn = unsafe extern "system" fn(usize);
    type GdipCreateBitmapFromHBITMAPFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32;
    type GdipSaveImageToFileFn = unsafe extern "system" fn(*mut c_void, *const u16, *const u8, *const c_void) -> i32;
    type GdipDisposeImageFn = unsafe extern "system" fn(*mut c_void) -> i32;

    unsafe {
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(0 as HWND) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if !opened {
            return None;
        }

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();

        // 1. Try raw registered PNG format first (e.g. copied from browsers, Discord, Figma)
        let png_name: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];
        let png_fmt = RegisterClipboardFormatW(png_name.as_ptr());
        if png_fmt != 0 {
            let h_png = GetClipboardData(png_fmt);
            if !h_png.is_null() {
                let ptr = GlobalLock(h_png) as *const u8;
                let size = GlobalSize(h_png);
                if !ptr.is_null() && size > 8 {
                    let slice = std::slice::from_raw_parts(ptr, size);
                    if slice.starts_with(b"\x89PNG\r\n\x1a\n") {
                        let file_path = std::env::temp_dir().join(format!("herdr_clip_{}.png", now));
                        if std::fs::write(&file_path, slice).is_ok() {
                            GlobalUnlock(h_png);
                            CloseClipboard();
                            return Some(file_path.to_string_lossy().to_string());
                        }
                    }
                }
                if !ptr.is_null() {
                    GlobalUnlock(h_png);
                }
            }
        }

        // 2. Try standard CF_BITMAP (2) via GDI+
        let h_bitmap = GetClipboardData(2); // 2 = CF_BITMAP
        if h_bitmap.is_null() {
            CloseClipboard();
            return None;
        }

        let gdiplus = LoadLibraryA(c"gdiplus.dll".as_ptr().cast());
        if gdiplus.is_null() {
            CloseClipboard();
            return None;
        }

        let startup_proc = GetProcAddress(gdiplus, c"GdiplusStartup".as_ptr().cast());
        let shutdown_proc = GetProcAddress(gdiplus, c"GdiplusShutdown".as_ptr().cast());
        let create_bitmap_proc = GetProcAddress(gdiplus, c"GdipCreateBitmapFromHBITMAP".as_ptr().cast());
        let save_image_proc = GetProcAddress(gdiplus, c"GdipSaveImageToFile".as_ptr().cast());
        let dispose_image_proc = GetProcAddress(gdiplus, c"GdipDisposeImage".as_ptr().cast());

        type FarProc = unsafe extern "system" fn() -> isize;

        let (startup, shutdown, create_bitmap, save_image, dispose_image): (
            GdiplusStartupFn,
            GdiplusShutdownFn,
            GdipCreateBitmapFromHBITMAPFn,
            GdipSaveImageToFileFn,
            GdipDisposeImageFn,
        ) = match (startup_proc, shutdown_proc, create_bitmap_proc, save_image_proc, dispose_image_proc) {
            (Some(s), Some(sd), Some(cb), Some(si), Some(di)) => (
                std::mem::transmute::<FarProc, GdiplusStartupFn>(s),
                std::mem::transmute::<FarProc, GdiplusShutdownFn>(sd),
                std::mem::transmute::<FarProc, GdipCreateBitmapFromHBITMAPFn>(cb),
                std::mem::transmute::<FarProc, GdipSaveImageToFileFn>(si),
                std::mem::transmute::<FarProc, GdipDisposeImageFn>(di),
            ),
            _ => {
                CloseClipboard();
                return None;
            }
        };

        let mut token = 0usize;
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: 0,
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };

        if startup(&mut token, &input, std::ptr::null_mut()) != 0 {
            CloseClipboard();
            return None;
        }

        let mut gdip_bitmap = std::ptr::null_mut();
        let status = create_bitmap(h_bitmap, std::ptr::null_mut(), &mut gdip_bitmap);
        CloseClipboard();

        if status != 0 || gdip_bitmap.is_null() {
            shutdown(token);
            return None;
        }

        let file_path = std::env::temp_dir().join(format!("herdr_clip_{}.png", now));

        let wide_path: Vec<u16> = OsStr::new(&file_path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // CLSID for PNG encoder: {557cf406-1a04-11d3-9a73-0000f81ef32e}
        let png_clsid: [u8; 16] = [
            0x06, 0xf4, 0x7c, 0x55,
            0x04, 0x1a,
            0xd3, 0x11,
            0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e,
        ];

        let save_status = save_image(
            gdip_bitmap,
            wide_path.as_ptr(),
            png_clsid.as_ptr(),
            std::ptr::null(),
        );

        dispose_image(gdip_bitmap);
        shutdown(token);

        if save_status == 0 {
            Some(file_path.to_string_lossy().to_string())
        } else {
            None
        }
    }
}
