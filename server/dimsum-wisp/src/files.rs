//! [`FileServer`] over WASI mounts: `GET`/`HEAD`, one `Range` (`206`), `ETag` and
//! `Last-Modified` validators, streamed in chunks so a 4K remux never sits in memory.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use dimsum_core::files::FileServer;

pub struct MountFiles;

const CHUNK: usize = 256 * 1024;

#[async_trait]
impl FileServer for MountFiles {
    async fn serve_file(&self, path: &Path, req: Request<Body>) -> Result<Response> {
        Ok(serve(path, &req))
    }
}

fn status(code: StatusCode) -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = code;
    r
}

fn serve(path: &Path, req: &Request<Body>) -> Response {
    let head = req.method() == Method::HEAD;
    if req.method() != Method::GET && !head {
        let mut r = status(StatusCode::METHOD_NOT_ALLOWED);
        r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return r;
    }
    let Ok(mut file) = File::open(path) else { return status(StatusCode::NOT_FOUND) };
    let Ok(meta) = file.metadata() else { return status(StatusCode::NOT_FOUND) };
    if !meta.is_file() {
        return status(StatusCode::NOT_FOUND);
    }
    let len = meta.len();
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let etag = format!("\"{mtime:x}-{len:x}\"");
    let last_modified = http_date(mtime);
    let get = |name: header::HeaderName| req.headers().get(name).and_then(|v| v.to_str().ok());

    let not_modified = match get(header::IF_NONE_MATCH) {
        Some(inm) => inm.split(',').any(|t| {
            let t = t.trim();
            t == "*" || t.trim_start_matches("W/") == etag
        }),
        None => get(header::IF_MODIFIED_SINCE) == Some(last_modified.as_str()),
    };

    let mut range = get(header::RANGE).map(|r| parse_range(r, len));
    if let Some(ir) = get(header::IF_RANGE)
        && ir != etag
        && ir != last_modified
    {
        range = None;
    }

    let mut res = Response::new(Body::empty());
    let h = res.headers_mut();
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(path)));
    h.insert(header::ETAG, HeaderValue::from_str(&etag).expect("hex etag"));
    h.insert(header::LAST_MODIFIED, HeaderValue::from_str(&last_modified).expect("ascii date"));
    if not_modified {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return res;
    }

    let (start, end) = match range {
        None => (0, len),
        Some(Range::Ok(s, e)) => {
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            let cr = format!("bytes {s}-{}/{len}", e - 1);
            res.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&cr).expect("ascii"));
            (s, e)
        }
        // Several ranges, or one we can't read: the whole file, as if none was asked for.
        Some(Range::Ignore) => (0, len),
        Some(Range::Unsatisfiable) => {
            let mut r = status(StatusCode::RANGE_NOT_SATISFIABLE);
            let cr = format!("bytes */{len}");
            r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&cr).expect("ascii"));
            return r;
        }
    };
    res.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(end - start));
    if head || start == end {
        return res;
    }
    if file.seek(SeekFrom::Start(start)).is_err() {
        return status(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let stream = futures_util::stream::unfold((file, end - start), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let mut buf = vec![0u8; CHUNK.min(left as usize)];
        match file.read(&mut buf) {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(Bytes::from(buf)), (file, left - n as u64)))
            }
            Err(e) => Some((Err(e), (file, 0))),
        }
    });
    *res.body_mut() = Body::from_stream(stream);
    res
}

#[derive(Debug, PartialEq)]
enum Range {
    /// `[start, end)`.
    Ok(u64, u64),
    Ignore,
    Unsatisfiable,
}

fn parse_range(v: &str, len: u64) -> Range {
    let Some(spec) = v.trim().strip_prefix("bytes=") else { return Range::Ignore };
    if spec.contains(',') {
        return Range::Ignore;
    }
    let Some((a, b)) = spec.trim().split_once('-') else { return Range::Ignore };
    let (a, b) = (a.trim(), b.trim());
    let parsed = if a.is_empty() {
        // The last `b` bytes.
        match b.parse::<u64>() {
            Ok(0) => return Range::Unsatisfiable,
            Ok(n) => (len.saturating_sub(n), len),
            Err(_) => return Range::Ignore,
        }
    } else {
        let Ok(s) = a.parse::<u64>() else { return Range::Ignore };
        let e = if b.is_empty() {
            len
        } else {
            match b.parse::<u64>() {
                Ok(e) if e >= s => (e + 1).min(len),
                _ => return Range::Ignore,
            }
        };
        (s, e)
    };
    if parsed.0 >= len { Range::Unsatisfiable } else { Range::Ok(parsed.0, parsed.1) }
}

fn content_type(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" => "video/mp2t",
        "m4s" => "video/iso.segment",
        "m3u8" => "application/vnd.apple.mpegurl",
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "vtt" => "text/vtt",
        "srt" => "application/x-subrip",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// IMF-fixdate, e.g. `Sun, 06 Nov 1994 08:49:37 GMT`.
fn http_date(secs: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{}, {d:02} {} {y} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[(m - 1) as usize],
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-99", 1000), Range::Ok(0, 100));
        assert_eq!(parse_range("bytes=900-", 1000), Range::Ok(900, 1000));
        assert_eq!(parse_range("bytes=-100", 1000), Range::Ok(900, 1000));
        assert_eq!(parse_range("bytes=-5000", 1000), Range::Ok(0, 1000));
        assert_eq!(parse_range("bytes=0-5000", 1000), Range::Ok(0, 1000));
        assert_eq!(parse_range("bytes=1000-", 1000), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=0-1,5-9", 1000), Range::Ignore);
        assert_eq!(parse_range("items=0-1", 1000), Range::Ignore);
        assert_eq!(parse_range("bytes=9-1", 1000), Range::Ignore);
    }

    #[test]
    fn dates() {
        assert_eq!(http_date(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }
}
