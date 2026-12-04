use std::ffi::OsStr;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::OsStrExt;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, GetLastError, BOOL, DUPLICATE_SAME_ACCESS,
    ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE, TRUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess,
};

use crate::protocol::frame::Frame;

pub fn resolve_pipe_path(session: Option<&str>, socket: Option<&str>) -> String {
    if let Some(s) = socket {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Ok(s) = std::env::var("HC_SOCKET") {
        if !s.is_empty() {
            return s;
        }
    }

    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());

    let sess = session
        .map(|s| s.to_string())
        .or_else(|| std::env::var("HC_SESSION").ok())
        .unwrap_or_else(|| "default".to_string());

    let target = format!(r"\\.\pipe\herdr-core-{}-{}.sock", user, sess);
    if sess != "default" && !std::path::Path::new(&target).exists() {
        let default_pipe = format!(r"\\.\pipe\herdr-core-{}-default.sock", user);
        if std::path::Path::new(&default_pipe).exists() {
            return default_pipe;
        }
    }
    target
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn connect(pipe_path: &str, autostart: bool) -> Result<(PipeReader, PipeWriter)> {
    let wide_path = to_wide(pipe_path);
    let mut autostart_attempted = false;

    let handle = loop {
        let h = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0, // exclusive
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };

        if h != INVALID_HANDLE_VALUE {
            break h;
        }

        let err = unsafe { GetLastError() };
        if err == ERROR_FILE_NOT_FOUND {
            if autostart && !autostart_attempted {
                autostart_attempted = true;
                // Launch hc server start
                let _ = Command::new("hc").args(["server", "start"]).status();
                thread::sleep(Duration::from_millis(500));
                continue;
            }
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("herdr-core named pipe not found: {}", pipe_path),
            ));
        } else if err == ERROR_PIPE_BUSY {
            unsafe {
                WaitNamedPipeW(wide_path.as_ptr(), 2000);
            }
            continue;
        } else {
            return Err(Error::from_raw_os_error(err as i32));
        }
    };

    // Duplicate handle for write thread
    let current_proc = unsafe { GetCurrentProcess() };
    let mut write_handle: HANDLE = null_mut();
    let dup_ok = unsafe {
        DuplicateHandle(
            current_proc,
            handle,
            current_proc,
            &mut write_handle,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };

    if dup_ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe { CloseHandle(handle) };
        return Err(Error::from_raw_os_error(err as i32));
    }

    let read_event = unsafe { CreateEventW(null(), TRUE, 0, null()) };
    let write_event = unsafe { CreateEventW(null(), TRUE, 0, null()) };

    if read_event == null_mut() || write_event == null_mut() {
        unsafe {
            if read_event != null_mut() {
                CloseHandle(read_event);
            }
            if write_event != null_mut() {
                CloseHandle(write_event);
            }
            CloseHandle(handle);
            CloseHandle(write_handle);
        }
        return Err(Error::last_os_error());
    }

    let reader = PipeReader {
        handle,
        event: read_event,
    };
    let writer = PipeWriter {
        handle: write_handle,
        event: write_event,
    };

    Ok((reader, writer))
}

pub struct PipeReader {
    handle: HANDLE,
    event: HANDLE,
}

unsafe impl Send for PipeReader {}

impl PipeReader {
    pub fn read_bytes(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.event;

        let mut bytes_read: u32 = 0;
        let ok: BOOL = unsafe {
            ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut bytes_read,
                &mut overlapped,
            )
        };

        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_IO_PENDING {
                let wait_ok = unsafe {
                    GetOverlappedResult(self.handle, &mut overlapped, &mut bytes_read, TRUE)
                };
                if wait_ok == 0 {
                    return Err(Error::last_os_error());
                }
            } else {
                return Err(Error::from_raw_os_error(err as i32));
            }
        }

        Ok(bytes_read as usize)
    }

    pub fn read_exact(&mut self, mut buf: &mut [u8]) -> Result<()> {
        while !buf.is_empty() {
            let n = self.read_bytes(buf)?;
            if n == 0 {
                return Err(Error::new(ErrorKind::UnexpectedEof, "pipe closed"));
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    pub fn read_line(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            self.read_exact(&mut byte)?;
            if byte[0] == b'\n' {
                break;
            }
            bytes.push(byte[0]);
        }
        String::from_utf8(bytes).map_err(|e| Error::new(ErrorKind::InvalidData, e))
    }

    pub fn read_frame(&mut self) -> Result<Frame> {
        let mut header = [0u8; 9];
        self.read_exact(&mut header)?;
        let (channel, kind, len) = Frame::decode_header(&header);
        let mut payload = vec![0u8; Frame::checked_len(len)?];
        self.read_exact(&mut payload)?;
        Ok(Frame::new(channel, kind, payload))
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        unsafe {
            if self.event != null_mut() {
                CloseHandle(self.event);
            }
            if self.handle != null_mut() {
                CloseHandle(self.handle);
            }
        }
    }
}

pub struct PipeWriter {
    handle: HANDLE,
    event: HANDLE,
}

unsafe impl Send for PipeWriter {}

impl PipeWriter {
    pub fn write_all(&mut self, mut buf: &[u8]) -> Result<()> {
        while !buf.is_empty() {
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = self.event;

            let mut bytes_written: u32 = 0;
            let ok: BOOL = unsafe {
                WriteFile(
                    self.handle,
                    buf.as_ptr(),
                    buf.len() as u32,
                    &mut bytes_written,
                    &mut overlapped,
                )
            };

            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_IO_PENDING {
                    let wait_ok = unsafe {
                        GetOverlappedResult(self.handle, &mut overlapped, &mut bytes_written, TRUE)
                    };
                    if wait_ok == 0 {
                        return Err(Error::last_os_error());
                    }
                } else {
                    return Err(Error::from_raw_os_error(err as i32));
                }
            }

            buf = &buf[bytes_written as usize..];
        }
        Ok(())
    }

    pub fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        let encoded = frame.encode();
        self.write_all(&encoded)
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        unsafe {
            if self.event != null_mut() {
                CloseHandle(self.event);
            }
            if self.handle != null_mut() {
                CloseHandle(self.handle);
            }
        }
    }
}
