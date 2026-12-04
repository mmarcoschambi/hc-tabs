#![allow(dead_code)]

pub const KIND_DATA: u8 = 0;
pub const KIND_CREDIT: u8 = 1;
pub const KIND_CLOSE: u8 = 2;
pub const KIND_RESIZE: u8 = 3;
pub const KIND_FOCUS: u8 = 4;
pub const KIND_FACTS: u8 = 5;
pub const KIND_AUTOMATIC_INPUT: u8 = 6;

pub const MAX_PAYLOAD_LEN: usize = 16 * 1024 * 1024; // 16 MiB

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub channel: u32,
    pub kind: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(channel: u32, kind: u8, payload: Vec<u8>) -> Self {
        Self { channel, kind, payload }
    }

    pub fn data(channel: u32, payload: Vec<u8>) -> Self {
        Self::new(channel, KIND_DATA, payload)
    }

    pub fn credit(channel: u32, bytes: u32) -> Self {
        Self::new(channel, KIND_CREDIT, bytes.to_le_bytes().to_vec())
    }

    pub fn close(channel: u32) -> Self {
        Self::new(channel, KIND_CLOSE, Vec::new())
    }

    pub fn resize(channel: u32, cols: u16, rows: u16) -> Self {
        let mut payload = Vec::with_capacity(4);
        payload.extend_from_slice(&cols.to_le_bytes());
        payload.extend_from_slice(&rows.to_le_bytes());
        Self::new(channel, KIND_RESIZE, payload)
    }

    pub fn encode(&self) -> Vec<u8> {
        let len = self.payload.len() as u32;
        let mut buf = Vec::with_capacity(9 + self.payload.len());
        buf.extend_from_slice(&self.channel.to_le_bytes());
        buf.push(self.kind);
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&self.payload);
        buf
    }

    /// The payload length a reader must allocate for, when the protocol can carry it.
    ///
    /// A header is nine unchecked bytes off the wire. One that declares four
    /// gigabytes would abort the client on the allocation before a single byte of
    /// the payload was read, so the declared length is checked first.
    pub fn checked_len(len: u32) -> std::io::Result<usize> {
        let len = len as usize;
        if len > MAX_PAYLOAD_LEN {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("frame payload of {len} bytes exceeds the {MAX_PAYLOAD_LEN}-byte limit"),
            ));
        }
        Ok(len)
    }

    pub fn decode_header(header: &[u8; 9]) -> (u32, u8, u32) {
        let channel = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let kind = header[4];
        let len = u32::from_le_bytes(header[5..9].try_into().unwrap());
        (channel, kind, len)
    }
}
