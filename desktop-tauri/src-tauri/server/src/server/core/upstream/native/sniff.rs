//! 上游原生响应未声明 `text/event-stream` 时的前缀探测。
//!
//! 某些上游（如 Codex 订阅的 `chatgpt.com/backend-api/codex/responses` 或中转代理）
//! 在返回 HTTP 200 SSE 流时会省略或改写 `Content-Type`。这里只预读确认流式/非流式
//! 所需的最小前缀并原样回放，不缓冲整条流、不重复写入调试报文。

use std::io;

use bytes::Bytes;
use futures::{stream::BoxStream, StreamExt};
use tokio::time::Instant;

use super::stream_error;
use crate::server::errors::GatewayError;

type Source = BoxStream<'static, Result<Bytes, io::Error>>;

const MAX_SNIFF_BYTES: usize = 16 * 1024;
const MAX_EVENT_LINE_BYTES: usize = 256;
const MAX_META_LINE_BYTES: usize = 4 * 1024;
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    EventStream,
    NotEventStream,
    NeedMore,
}

pub(super) async fn detect_event_stream(
    mut source: Source,
    deadline: Instant,
    timeout_message: String,
) -> Result<(bool, Source), (GatewayError, Vec<Bytes>)> {
    let mut chunks = Vec::new();
    match tokio::time::timeout_at(deadline, read_decision(&mut source, &mut chunks)).await {
        Ok(Ok(is_sse)) => {
            let replayed = futures::stream::iter(chunks.into_iter().map(Ok))
                .chain(source)
                .boxed();
            Ok((is_sse, replayed))
        }
        Ok(Err(error)) => Err((error, chunks)),
        Err(_) => Err((GatewayError::with_status(502, timeout_message), chunks)),
    }
}

async fn read_decision(source: &mut Source, chunks: &mut Vec<Bytes>) -> Result<bool, GatewayError> {
    let mut prefix = Vec::new();
    while let Some(item) = source.next().await {
        let chunk = item.map_err(stream_error)?;
        if chunk.is_empty() {
            continue;
        }
        let remain = (MAX_SNIFF_BYTES + MAX_EVENT_LINE_BYTES).saturating_sub(prefix.len());
        if remain > 0 {
            prefix.extend_from_slice(&chunk[..chunk.len().min(remain)]);
        }
        chunks.push(chunk);
        match classify_prefix(&prefix) {
            Decision::EventStream => return Ok(true),
            Decision::NotEventStream => return Ok(false),
            Decision::NeedMore if prefix.len() >= MAX_SNIFF_BYTES => return Ok(false),
            Decision::NeedMore => {}
        }
    }
    Ok(false)
}

fn classify_prefix(buf: &[u8]) -> Decision {
    if buf.is_empty() {
        return Decision::NeedMore;
    }
    if buf.len() < UTF8_BOM.len() && UTF8_BOM.starts_with(buf) {
        return Decision::NeedMore;
    }
    let mut pos = if buf.starts_with(UTF8_BOM) {
        UTF8_BOM.len()
    } else {
        0
    };
    loop {
        while pos < buf.len() {
            match buf[pos] {
                b'\n' => pos += 1,
                b'\r' => {
                    if pos + 1 >= buf.len() {
                        return Decision::NeedMore;
                    }
                    if buf[pos + 1] == b'\n' {
                        pos += 2;
                    } else {
                        return Decision::NotEventStream;
                    }
                }
                _ => break,
            }
        }
        if pos >= buf.len() {
            return Decision::NeedMore;
        }
        let rem = &buf[pos..];
        if let Some(after) = rem.strip_prefix(b"event:") {
            if let Some(nl) = after.iter().position(|&b| b == b'\n') {
                let line = after[..nl].strip_suffix(b"\r").unwrap_or(&after[..nl]);
                let name = trim_ascii_hspace(line);
                if !name.is_empty()
                    && name.len() <= 128
                    && name.iter().all(|&b| is_event_name_byte(b))
                {
                    return Decision::EventStream;
                }
                return Decision::NotEventStream;
            }
            if after.len() > MAX_EVENT_LINE_BYTES {
                return Decision::NotEventStream;
            }
            if after
                .iter()
                .all(|&b| is_event_name_byte(b) || matches!(b, b' ' | b'\t' | b'\r'))
            {
                return Decision::NeedMore;
            }
            return Decision::NotEventStream;
        }
        if b"event:".starts_with(rem) {
            return Decision::NeedMore;
        }
        if let Some(after) = rem.strip_prefix(b"data:") {
            let trimmed = trim_ascii_hspace_start(after);
            if trimmed.is_empty() {
                return if after.len() > 64 {
                    Decision::NotEventStream
                } else {
                    Decision::NeedMore
                };
            }
            return if trimmed[0] == b'{' {
                Decision::EventStream
            } else {
                Decision::NotEventStream
            };
        }
        if b"data:".starts_with(rem) {
            return Decision::NeedMore;
        }
        if rem.starts_with(b":") || rem.starts_with(b"id:") || rem.starts_with(b"retry:") {
            if let Some(nl) = rem.iter().position(|&b| b == b'\n') {
                if let Some(after) = rem[..nl].strip_prefix(b"retry:") {
                    let value = trim_ascii_hspace(after.strip_suffix(b"\r").unwrap_or(after));
                    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
                        return Decision::NotEventStream;
                    }
                }
                pos += nl + 1;
                continue;
            }
            return if rem.len() > MAX_META_LINE_BYTES {
                Decision::NotEventStream
            } else {
                Decision::NeedMore
            };
        }
        if b"id:".starts_with(rem) || b"retry:".starts_with(rem) {
            return Decision::NeedMore;
        }
        return Decision::NotEventStream;
    }
}

fn is_event_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

fn trim_ascii_hspace_start(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if matches!(first, b' ' | b'\t') {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn trim_ascii_hspace(bytes: &[u8]) -> &[u8] {
    let mut bytes = trim_ascii_hspace_start(bytes);
    while let Some((&last, rest)) = bytes.split_last() {
        if matches!(last, b' ' | b'\t') {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}
