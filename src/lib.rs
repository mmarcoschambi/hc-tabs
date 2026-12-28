pub mod app;
pub mod approve;
pub mod attach;
pub mod cli;
pub mod clipboard;
pub mod close;
pub mod cursor;
pub mod events;
pub mod glyphs;
pub mod hostcaps;
pub mod hostwin;
pub mod icon;
pub mod keymap;
pub mod new_cmd;
pub mod newterm;
pub mod mouse;
pub mod notify;
pub mod pacing;
pub mod panes;
pub mod paste;
pub mod program;
pub mod protocol;
pub mod quickterm;
pub mod render;
pub mod rename;
pub mod restore;
pub mod session_lock;
pub mod sidebar;
pub mod space_cmd;
pub mod spaces_doc;
pub mod tabstrip;
pub mod transport;
pub mod vt;
pub mod width;

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Optional explicit log file. Setting it also enables logging in release builds.
const LOG_ENV: &str = "HC_TABS_LOG";

/// The log is a development aid: past this size it is rotated (truncated) so it
/// can never grow unbounded like the old hardcoded `debug.log` did.
const LOG_MAX_BYTES: u64 = 1024 * 1024;

fn log_enabled() -> bool {
    // Resolved once: `log_debug` sits on hot paths and reading the environment
    // on every call is a Win32 call per frame.
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        cfg!(debug_assertions)
            || std::env::var(LOG_ENV)
                .map(|value| !value.is_empty())
                .unwrap_or(false)
    })
}

fn log_path() -> PathBuf {
    // `cargo test` links this crate with `cfg(test)`: its fixtures must never land
    // in the log a user reads after a toast or a tab misbehaved, which is exactly
    // what made the notification diagnosis slower (`alert 'pane' ... dropped`).
    if cfg!(test) {
        return std::env::temp_dir().join(format!("hc-tabs-tests-{}.log", std::process::id()));
    }

    if let Ok(explicit) = std::env::var(LOG_ENV) {
        if !explicit.is_empty() {
            return PathBuf::from(explicit);
        }
    }

    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("TEMP"))
        .unwrap_or_else(|_| ".".to_string());

    PathBuf::from(base).join("hc-tabs").join("hc-tabs.log")
}

/// The open log file, kept for the life of the process.
///
/// Opening and closing it on every call meant four blocking file-system calls
/// (`create_dir_all`, `metadata`, `open`, `close`) per logged line. During a PTY
/// burst that ran on the main loop and stalled the event handling by
/// milliseconds per iteration.
struct LogSink {
    path: PathBuf,
    file: Option<File>,
    written: u64,
    /// Reused for every line: one buffer and one `write_all` per line.
    line: String,
}

fn log_sink() -> &'static Mutex<LogSink> {
    static SINK: OnceLock<Mutex<LogSink>> = OnceLock::new();
    SINK.get_or_init(|| {
        Mutex::new(LogSink {
            path: log_path(),
            file: None,
            written: 0,
            line: String::with_capacity(256),
        })
    })
}

impl LogSink {
    fn open(&mut self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }

        // A log inherited from an earlier run may already be at the limit.
        if std::fs::metadata(&self.path)
            .map(|meta| meta.len() >= LOG_MAX_BYTES)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(&self.path);
        }

        self.written = std::fs::metadata(&self.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        self.file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .ok();
    }

    fn write_line(&mut self, args: std::fmt::Arguments<'_>) {
        if self.file.is_none() {
            self.open();
        }

        let now = std::time::SystemTime::now();
        let d = now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let ms = d.as_millis();
        self.line.clear();
        let _ = std::fmt::write(
            &mut self.line,
            format_args!("[{}.{:03}] {}\n", ms / 1000, ms % 1000, args),
        );

        let written = match self.file.as_mut() {
            Some(file) => file.write_all(self.line.as_bytes()),
            None => return,
        };
        if written.is_err() {
            self.file = None;
            return;
        }
        self.written += self.line.len() as u64;

        if self.written >= LOG_MAX_BYTES {
            // Drop the handle before deleting: Windows cannot remove a file
            // that is still open, and the next line reopens it empty.
            self.file = None;
            let _ = std::fs::remove_file(&self.path);
            self.written = 0;
        }
    }
}

/// Write one log line from already-lazy formatting arguments.
///
/// Call the `log_debug!` macro instead of this function: it hands over a
/// `format_args!`, so a disabled log costs one cached flag check and nothing is
/// formatted or allocated.
pub fn log_write(args: std::fmt::Arguments<'_>) {
    if !log_enabled() {
        return;
    }
    // A poisoned lock only means another thread panicked while logging; the
    // log is a development aid, never a reason to bring the app down.
    let Ok(mut sink) = log_sink().lock() else {
        return;
    };
    sink.write_line(args);
}

/// Log a line, formatting it only when logging is actually enabled.
#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)*) => {
        $crate::log_write(format_args!($($arg)*))
    };
}

/// xterm SGR mouse report for a wheel event: `ESC [ < Cb ; Cx ; Cy M`.
///
/// Wheel buttons are 64 (up) and 65 (down), and Shift adds 4 to the button code.
/// TUI agents such as Pi, OpenCode and AGY only scroll when they receive this;
/// sending PageUp/PageDown instead corrupted their layout.
pub fn sgr_wheel(col: u16, row: u16, up: bool, shift: bool) -> Vec<u8> {
    let mut button: u16 = if up { 64 } else { 65 };
    if shift {
        button += 4;
    }
    format!("\x1b[<{};{};{}M", button, col.max(1), row.max(1)).into_bytes()
}

/// Legacy X10 mouse report for a wheel event: `ESC [ M` + three bytes.
///
/// Each field is the value plus 32, so coordinates clamp at 223. Used by panes
/// that report mouse events without asking for the SGR encoding.
pub fn x10_wheel(col: u16, row: u16, up: bool, shift: bool) -> Vec<u8> {
    let mut button: u16 = if up { 64 } else { 65 };
    if shift {
        button += 4;
    }
    let encode = |value: u16| (32 + value.min(223)) as u8;
    vec![
        0x1b,
        b'[',
        b'M',
        encode(button),
        encode(col.max(1)),
        encode(row.max(1)),
    ]
}

/// xterm SGR mouse report for a button event: `ESC [ < Cb ; Cx ; Cy M|m`.
///
/// `button` is 0 for the left button, 1 middle, 2 right and 32 for motion while
/// the left button is held; Shift adds 4. A lowercase `m` marks the release.
pub fn sgr_mouse(col: u16, row: u16, button: u16, release: bool, shift: bool) -> Vec<u8> {
    let mut code = button;
    if shift {
        code += 4;
    }
    let final_byte = if release { 'm' } else { 'M' };
    format!(
        "\x1b[<{};{};{}{}",
        code,
        col.max(1),
        row.max(1),
        final_byte
    )
    .into_bytes()
}

#[cfg(test)]
mod log_tests {
    use super::*;

    fn temp_log(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("hc_log_{}_{}.log", tag, std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn sink_for(path: PathBuf) -> LogSink {
        LogSink {
            path,
            file: None,
            written: 0,
            line: String::with_capacity(256),
        }
    }

    /// The handle is opened once and kept, and every line lands in the file.
    #[test]
    fn lines_are_appended_through_one_open_handle() {
        let path = temp_log("append");
        let mut sink = sink_for(path.clone());

        sink.write_line(format_args!("first {}", 1));
        let opened = sink.file.is_some();
        sink.write_line(format_args!("second {}", 2));

        let text = std::fs::read_to_string(&path).expect("log file is written");
        assert!(text.contains("first 1"), "first line missing: {text:?}");
        assert!(text.contains("second 2"), "second line missing: {text:?}");
        assert_eq!(text.lines().count(), 2, "one line per call: {text:?}");
        assert!(opened, "the file must stay open between lines");

        let _ = std::fs::remove_file(&path);
    }

    /// Reaching the size limit truncates the log instead of letting it grow, and
    /// the next line recreates it.
    #[test]
    fn the_log_is_truncated_at_the_size_limit() {
        let path = temp_log("rotate");
        let mut sink = sink_for(path.clone());

        let big = "x".repeat((LOG_MAX_BYTES as usize / 2) + 1);
        sink.write_line(format_args!("{big}"));
        sink.write_line(format_args!("{big}"));
        assert!(!path.exists(), "the full log is removed at the limit");

        sink.write_line(format_args!("after rotation"));
        let text = std::fs::read_to_string(&path).expect("the log is recreated");
        assert_eq!(text.lines().count(), 1, "only the fresh line: {text:?}");
        assert!(text.contains("after rotation"));

        let _ = std::fs::remove_file(&path);
    }
}
