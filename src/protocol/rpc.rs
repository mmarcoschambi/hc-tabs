use std::io::{Error, ErrorKind, Result};
use serde::Serialize;

use crate::protocol::frame::{Frame, KIND_DATA};
use crate::protocol::types::{HelloParams, HelloResult, JsonRpcRequest, JsonRpcResponse};
use crate::transport::win_pipe::{PipeReader, PipeWriter};

pub fn perform_handshake(
    reader: &mut PipeReader,
    writer: &mut PipeWriter,
) -> Result<HelloResult> {
    let req = JsonRpcRequest::new(
        1,
        "hello",
        HelloParams {
            generation: 1,
            framed: true,
        },
    );
    let mut payload = serde_json::to_vec(&req)
        .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
    payload.push(b'\n');

    writer.write_all(&payload)?;

    let line = reader.read_line()?;
    let res: JsonRpcResponse<HelloResult> = serde_json::from_str(&line)
        .map_err(|e| Error::new(ErrorKind::InvalidData, format!("bad handshake JSON: {}, line={}", e, line)))?;

    if let Some(err) = res.error {
        return Err(Error::new(
            ErrorKind::Other,
            format!("hello RPC error {}: {}", err.code, err.message),
        ));
    }

    let hello = res.result.ok_or_else(|| {
        Error::new(ErrorKind::InvalidData, "missing hello result in handshake")
    })?;

    if hello.generation != 1 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("unsupported generation: expected 1, got {}", hello.generation),
        ));
    }

    Ok(hello)
}

pub fn send_framed_rpc<P: Serialize>(
    writer: &mut PipeWriter,
    id: u64,
    method: &str,
    params: P,
) -> Result<()> {
    let req = JsonRpcRequest::new(id, method, params);
    let json_bytes = serde_json::to_vec(&req)
        .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
    let frame = Frame::new(0, KIND_DATA, json_bytes);
    writer.write_frame(&frame)
}

pub fn send_subscribe(writer: &mut PipeWriter, id: u64) -> Result<()> {
    send_framed_rpc(writer, id, "events.subscribe", serde_json::json!({}))
}
