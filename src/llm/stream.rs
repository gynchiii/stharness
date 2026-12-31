//! The SSE frame state machine shared by every backend. A malformed frame is
//! counted and skipped; it never ends the stream.

use crate::http::ClientResponse;
use crate::llm::types::*;
use crate::llm::types::{ApiError, Cancel};

const MAX_FRAME_BYTES: usize = 1 << 20;

/// Read an SSE body, calling `on_frame` with each complete data payload.
/// Returns the number of frames that could not be read.
pub fn read_sse(
    resp: &mut ClientResponse,
    cancel: &Cancel,
    first: std::time::Duration,
    rest: std::time::Duration,
    on_frame: &mut dyn FnMut(&str) -> Result<bool, ApiError>,
) -> Result<usize, ApiError> {
    let mut dropped = 0usize;
    let mut pending: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    let mut has_data = false;
    let mut skipping = false;
    let mut buf = [0u8; 8192];
    let mut idle = first;
    loop {
        let n = match resp.next_chunk(&mut buf, idle, cancel) {
            Ok(n) => n,
            Err(e) => {
                if e.kind == crate::http::HttpErrorKind::Canceled {
                    return Err(ApiError {
                        kind: KIND_CANCELED.into(),
                        status: 0,
                        message: "The request was cancelled".into(),
                        body: String::new(),
                        op: "chat".into(),
                        retry_after: std::time::Duration::ZERO,
                    });
                }
                if e.kind == crate::http::HttpErrorKind::Timeout {
                    return Err(stalled_error("chat", idle));
                }
                return Err(classify("chat", "", "", 0, "", Some(&e)));
            }
        };
        if n == 0 {
            break;
        }
        pending.extend_from_slice(&buf[..n]);
        loop {
            let Some(pos) = pending.iter().position(|&b| b == b'\n') else {
                break;
            };
            let mut line: Vec<u8> = pending.drain(..=pos).collect();
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if process_line(
                &line,
                &mut data,
                &mut has_data,
                &mut skipping,
                &mut dropped,
                &mut idle,
                first,
                rest,
                on_frame,
            )? {
                return Ok(dropped);
            }
        }
        if pending.len() > MAX_FRAME_BYTES {
            dropped += 1;
            pending.clear();
        }
    }
    if has_data && !skipping {
        let _ = on_frame(&String::from_utf8_lossy(&data));
    }
    Ok(dropped)
}

#[allow(clippy::too_many_arguments)]
fn process_line(
    line: &[u8],
    data: &mut Vec<u8>,
    has_data: &mut bool,
    skipping: &mut bool,
    dropped: &mut usize,
    idle: &mut std::time::Duration,
    first: std::time::Duration,
    rest: std::time::Duration,
    on_frame: &mut dyn FnMut(&str) -> Result<bool, ApiError>,
) -> Result<bool, ApiError> {
    if line.is_empty() {
        if *has_data && !*skipping {
            let payload = String::from_utf8_lossy(data).to_string();
            let stop = on_frame(&payload)?;
            *idle = rest;
            if stop {
                // The stream asked to stop after this frame; leaving the loop
                // now avoids a zero timeout being reported as a stall.
                return Ok(true);
            }
        }
        data.clear();
        *has_data = false;
        *skipping = false;
        return Ok(false);
    }
    if line[0] == b':' {
        return Ok(false);
    }
    if let Some(rest) = line.strip_prefix(b"data:") {
        let value = rest.strip_prefix(b" ").unwrap_or(rest);
        if *has_data {
            data.push(b'\n');
        }
        data.extend_from_slice(value);
        *has_data = true;
        if data.len() > MAX_FRAME_BYTES {
            *dropped += 1;
            data.clear();
            *has_data = false;
            *skipping = true;
        }
    } else if line.starts_with(b"event:") || line.starts_with(b"id:") || line.starts_with(b"retry:")
    {
        // Named fields this parser does not use.
    } else {
        *dropped += 1;
    }
    let _ = first;
    Ok(false)
}

/// Whole-body fallback for a server that ignored stream:true.
pub fn read_whole(
    resp: &mut ClientResponse,
    cancel: &Cancel,
    timeout: std::time::Duration,
    max_bytes: usize,
) -> Result<Vec<u8>, ApiError> {
    resp.read_body(timeout, cancel, max_bytes).map_err(|e| {
        if e.kind == crate::http::HttpErrorKind::Canceled {
            ApiError {
                kind: KIND_CANCELED.into(),
                status: 0,
                message: "The request was cancelled".into(),
                body: String::new(),
                op: "chat".into(),
                retry_after: std::time::Duration::ZERO,
            }
        } else {
            classify("chat", "", "", 0, "", Some(&e))
        }
    })
}

pub fn parse_usage(v: &crate::json::Value) -> Option<CapturedUsage> {
    let prompt = v
        .opt_int("prompt_tokens")
        .or_else(|| v.opt_int("input_tokens"))?;
    let completion = v
        .opt_int("completion_tokens")
        .or_else(|| v.opt_int("output_tokens"))
        .unwrap_or(0);
    let total = v.opt_int("total_tokens").unwrap_or(prompt + completion);
    let cached = v
        .get("prompt_tokens_details")
        .and_then(|d| d.opt_int("cached_tokens"))
        .or_else(|| v.opt_int("cached_tokens"));
    Some(CapturedUsage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: total,
        cached_tokens: cached,
    })
}

pub fn null() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_frame_ends_the_reader_instead_of_timing_out_at_zero() {
        let mut data = Vec::new();
        let mut has_data = false;
        let mut skipping = false;
        let mut dropped = 0usize;
        let mut idle = std::time::Duration::from_secs(90);
        let mut frames = 0usize;
        let mut on = |_payload: &str| {
            frames += 1;
            Ok(frames == 1)
        };
        let mut feed = |line: &[u8],
                        data: &mut Vec<u8>,
                        has_data: &mut bool,
                        skipping: &mut bool,
                        dropped: &mut usize,
                        idle: &mut std::time::Duration,
                        on: &mut dyn FnMut(&str) -> Result<bool, ApiError>| {
            process_line(
                line,
                data,
                has_data,
                skipping,
                dropped,
                idle,
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(90),
                on,
            )
        };
        assert!(!feed(
            b"data: {\"a\":1}",
            &mut data,
            &mut has_data,
            &mut skipping,
            &mut dropped,
            &mut idle,
            &mut on
        )
        .unwrap());
        assert!(feed(
            b"",
            &mut data,
            &mut has_data,
            &mut skipping,
            &mut dropped,
            &mut idle,
            &mut on
        )
        .unwrap());
        assert_eq!(idle, std::time::Duration::from_secs(90));
        assert_eq!(frames, 1);
    }
}
