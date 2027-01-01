//! Blocking reads and writes on WASI streams.

use anyhow::{Result, anyhow};
use wasi::io::streams::{InputStream, OutputStream, StreamError};

fn stream_err(e: StreamError) -> anyhow::Error {
    match e {
        StreamError::Closed => anyhow!("stream closed"),
        StreamError::LastOperationFailed(e) => anyhow!("stream: {}", e.to_debug_string()),
    }
}

/// Writes all of `buf` as fast as the host takes it (backpressure via `check-write`).
pub fn write_all(out: &OutputStream, mut buf: &[u8]) -> Result<()> {
    while !buf.is_empty() {
        let n = out.check_write().map_err(stream_err)?;
        if n == 0 {
            out.subscribe().block();
            continue;
        }
        let n = (n as usize).min(buf.len());
        out.write(&buf[..n]).map_err(stream_err)?;
        buf = &buf[n..];
    }
    // Hand it on now: a player waits for every segment byte.
    out.flush().map_err(stream_err)?;
    Ok(())
}

/// Reads to the end, failing past `limit` bytes.
pub fn read_all(input: &InputStream, limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        match input.blocking_read(64 * 1024) {
            Ok(chunk) => out.extend_from_slice(&chunk),
            Err(StreamError::Closed) => return Ok(out),
            Err(e) => return Err(stream_err(e)),
        }
        if out.len() > limit {
            return Err(anyhow!("body larger than {limit} bytes"));
        }
    }
}
