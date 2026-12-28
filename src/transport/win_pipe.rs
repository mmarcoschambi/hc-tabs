use std::ffi::OsStr;
use std::io::{Error, ErrorKind, Read, Result};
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

    if read_event.is_null() || write_event.is_null() {
        unsafe {
            if !read_event.is_null() {
                CloseHandle(read_event);
            }
            if !write_event.is_null() {
                CloseHandle(write_event);
            }
            CloseHandle(handle);
            CloseHandle(write_handle);
        }
        return Err(Error::last_os_error());
    }

    let reader = PipeReader {
        source: FrameSource::new(PipeRead {
            handle,
            event: read_event,
        }),
    };
    let writer = PipeWriter {
        handle: write_handle,
        event: write_event,
    };

    Ok((reader, writer))
}

/// One `ReadFile` brings in this much, and the reader serves frames and lines from it.
pub const READ_CHUNK: usize = 64 * 1024;

/// The read half of the pipe, as a plain [`Read`].
///
/// The overlapped Win32 I/O stays here; everything above it works on a byte stream,
/// which is what makes the buffering testable without a pipe.
pub struct PipeRead {
    handle: HANDLE,
    event: HANDLE,
}

unsafe impl Send for PipeRead {}

impl Read for PipeRead {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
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
                    GetOverlappedResult(self.handle, &overlapped, &mut bytes_read, TRUE)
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
}

impl Drop for PipeRead {
    fn drop(&mut self) {
        unsafe {
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Buffered frame and line reader over any byte stream.
///
/// A frame is a nine-byte header plus a payload, and reading them straight off the
/// handle cost two `ReadFile` calls per frame; `read_line` cost one per byte. Serving
/// both from a chunk in memory turns that into one read per chunk.
pub struct FrameSource<R> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
    filled: usize,
}

impl<R: Read> FrameSource<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: vec![0; READ_CHUNK],
            pos: 0,
            filled: 0,
        }
    }

    fn buffered(&self) -> usize {
        self.filled.saturating_sub(self.pos)
    }

    /// Move the window onto the stream. `Ok(0)` means end of stream.
    fn refill(&mut self) -> Result<usize> {
        self.pos = 0;
        self.filled = 0;
        let read = self.inner.read(&mut self.buf)?;
        self.filled = read;
        Ok(read)
    }

    /// Up to `out.len()` bytes from the buffer; `Ok(0)` means end of stream.
    pub fn read_some(&mut self, out: &mut [u8]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.buffered() == 0 && self.refill()? == 0 {
            return Ok(0);
        }
        let take = self.buffered().min(out.len());
        out[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
        self.pos += take;
        Ok(take)
    }

    pub fn read_exact(&mut self, out: &mut [u8]) -> Result<()> {
        let mut done = 0;
        while done < out.len() {
            let read = self.read_some(&mut out[done..])?;
            if read == 0 {
                return Err(Error::new(ErrorKind::UnexpectedEof, "pipe closed"));
            }
            done += read;
        }
        Ok(())
    }

    pub fn read_line(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        loop {
            if self.buffered() == 0 && self.refill()? == 0 {
                return Err(Error::new(ErrorKind::UnexpectedEof, "pipe closed"));
            }
            match self.buf[self.pos..self.filled]
                .iter()
                .position(|byte| *byte == b'\n')
            {
                Some(at) => {
                    bytes.extend_from_slice(&self.buf[self.pos..self.pos + at]);
                    self.pos += at + 1;
                    break;
                }
                None => {
                    bytes.extend_from_slice(&self.buf[self.pos..self.filled]);
                    self.pos = self.filled;
                }
            }
        }
        String::from_utf8(bytes).map_err(|err| Error::new(ErrorKind::InvalidData, err))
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

pub struct PipeReader {
    source: FrameSource<PipeRead>,
}

impl PipeReader {
    pub fn read_frame(&mut self) -> Result<Frame> {
        self.source.read_frame()
    }

    pub fn read_line(&mut self) -> Result<String> {
        self.source.read_line()
    }
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.source.read_some(buf)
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
                        GetOverlappedResult(self.handle, &overlapped, &mut bytes_written, TRUE)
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
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Counts how many times the stream underneath was asked for bytes.
    struct Counting<R> {
        inner: R,
        reads: usize,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            self.reads += 1;
            self.inner.read(buf)
        }
    }

    /// Hands out at most `step` bytes per read, the way a pipe does under load.
    struct Fragmented {
        data: Vec<u8>,
        pos: usize,
        step: usize,
    }

    impl Read for Fragmented {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            let room = self.step.min(buf.len());
            let take = room.min(self.data.len() - self.pos);
            buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    fn encoded(frames: &[Frame]) -> Vec<u8> {
        frames.iter().flat_map(Frame::encode).collect()
    }

    #[test]
    fn three_frames_in_one_chunk_cost_one_read() {
        let frames = vec![
            Frame::data(1, b"first".to_vec()),
            Frame::data(2, b"second".to_vec()),
            Frame::close(1),
        ];
        let mut counting = Counting {
            inner: Cursor::new(encoded(&frames)),
            reads: 0,
        };

        {
            let mut source = FrameSource::new(&mut counting);
            for expected in &frames {
                assert_eq!(&source.read_frame().expect("frame"), expected);
            }
        }
        assert_eq!(counting.reads, 1, "a chunk of frames is one read, not one per frame");
    }

    #[test]
    fn a_frame_split_across_reads_still_arrives_whole() {
        let frame = Frame::data(7, b"a payload that lands in pieces".to_vec());
        let fragmented = Fragmented {
            data: frame.encode(),
            pos: 0,
            step: 3,
        };

        let mut source = FrameSource::new(fragmented);
        assert_eq!(source.read_frame().expect("frame"), frame);
    }

    #[test]
    fn a_line_costs_chunks_not_bytes() {
        let payload = b"{\"jsonrpc\":\"2.0\",\"id\":1}\n{\"id\":2}\n".to_vec();
        let bytes = payload.len();
        let mut counting = Counting {
            inner: Fragmented {
                data: payload,
                pos: 0,
                step: 5,
            },
            reads: 0,
        };

        {
            let mut source = FrameSource::new(&mut counting);
            assert_eq!(
                source.read_line().expect("first line"),
                "{\"jsonrpc\":\"2.0\",\"id\":1}"
            );
            assert_eq!(source.read_line().expect("second line"), "{\"id\":2}");
        }
        assert!(
            counting.reads < bytes / 3,
            "read_line must not cost one read per byte: {} reads for {bytes} bytes",
            counting.reads
        );
    }

    #[test]
    fn a_length_beyond_the_protocol_is_rejected_before_allocating() {
        let mut header = Frame::data(1, Vec::new()).encode();
        header[5..9].copy_from_slice(&u32::MAX.to_le_bytes());

        let mut source = FrameSource::new(Cursor::new(header));
        let err = source.read_frame().expect_err("a 4 GiB frame is not a frame");
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }
}
