// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an inspected exchange looks like to an operator. Port of
//! `provide.uterm.tunnel.http_proxy`.

use std::collections::BTreeMap;
use std::io::Read;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use flate2::read::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use hyper::header::{
    HeaderMap, HeaderName, HeaderValue, CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, HOST,
    PROXY_AUTHENTICATE, PROXY_AUTHORIZATION, TE, TRAILER, TRANSFER_ENCODING, UPGRADE,
};
use percent_encoding::{percent_encode, CONTROLS};
use serde_json::{Map, Value};

/// Largest body echoed inline.
pub const BODY_MAX_BYTES: usize = 256 * 1024;

/// Most encodings undone on one body.
const MAX_ENCODINGS: usize = 4;

/// Content-type prefixes treated as opaque: summarised, never inlined.
const BINARY_CONTENT_TYPES: [&str; 9] = [
    "image/",
    "audio/",
    "video/",
    "application/octet-stream",
    "application/zip",
    "application/gzip",
    "application/pdf",
    "application/wasm",
    "font/",
];

/// Whether a `Content-Type` names binary content.
#[must_use]
pub fn is_binary_content_type(content_type: &str) -> bool {
    let lower = content_type.to_lowercase();
    let essence = lower.split(';').next().unwrap_or_default().trim();
    BINARY_CONTENT_TYPES
        .iter()
        .any(|prefix| essence.starts_with(prefix))
}

/// The body fields of an inspection event: always `body_size`, then one of
/// `body_binary`, `body_truncated` or `body_b64` for a non-empty body.
#[must_use]
pub fn encode_body(body: &[u8], content_type: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("body_size".to_owned(), body.len().into());
    if body.is_empty() {
        return out;
    }
    let (key, value): (&str, Value) = if is_binary_content_type(content_type) {
        ("body_binary", true.into())
    } else if body.len() > BODY_MAX_BYTES {
        ("body_truncated", true.into())
    } else {
        ("body_b64", STANDARD.encode(body).into())
    };
    out.insert(key.to_owned(), value);
    out
}

fn human_size(n: usize) -> String {
    const KIB: usize = 1024;
    // Display only, to one decimal place.
    #[allow(clippy::cast_precision_loss)]
    let value = n as f64;
    if n < KIB {
        format!("{n}B")
    } else if n < KIB * KIB {
        format!("{:.1}KB", value / 1024.0)
    } else {
        format!("{:.1}MB", value / (1024.0 * 1024.0))
    }
}

/// `raw` with everything but printable ASCII percent-encoded, which leaves a
/// terminal nothing to act on. A percent sign stands, so a request path that is
/// already encoded comes out as it was sent. It is never decoded: that would
/// turn `%3F` into the start of a query and `%1B` into an escape sequence.
pub(super) fn printable(raw: &[u8]) -> String {
    percent_encode(raw, CONTROLS).to_string()
}

/// The headers that are about one connection and end with it: those RFC 9110
/// §7.6.1 lists, the credentials for a proxy, the trailers, which are not passed
/// on, and whatever `Connection` names.
pub(super) struct HopByHop(Vec<String>);

impl HopByHop {
    pub(super) fn of(headers: &HeaderMap) -> Self {
        let lines = headers.get_all(CONNECTION).iter();
        let named = lines.flat_map(|line| line.as_bytes().split(|&b| b == b','));
        Self(
            named
                .map(|name| String::from_utf8_lossy(name).trim().to_ascii_lowercase())
                .collect(),
        )
    }

    pub(super) fn contains(&self, name: &HeaderName) -> bool {
        [
            CONNECTION,
            PROXY_AUTHENTICATE,
            PROXY_AUTHORIZATION,
            TE,
            TRAILER,
            TRANSFER_ENCODING,
            UPGRADE,
        ]
        .contains(name)
            || matches!(name.as_str(), "keep-alive" | "proxy-connection")
            || self.0.iter().any(|named| named == name.as_str())
    }
}

/// The headers of a request that go on to the target, which those of `hop` do
/// not. The client sets the framing from the body it sends, which an
/// interceptor may have replaced.
///
/// # Errors
///
/// What makes a name or value (an interceptor's, that is) no header.
pub(super) fn forwarded_request_headers(
    headers: &BTreeMap<String, Vec<u8>>,
    hop: &HopByHop,
) -> Result<HeaderMap, String> {
    let mut forwarded = HeaderMap::new();
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| e.to_string())?;
        if [HOST, CONTENT_LENGTH].contains(&name) || hop.contains(&name) {
            continue;
        }
        let value = HeaderValue::from_bytes(value).map_err(|e| e.to_string())?;
        forwarded.insert(name, value);
    }
    Ok(forwarded)
}

/// `body` without the `Content-Encoding` its headers name, and the headers
/// without that and the length it had. An encoding not known here is left on.
///
/// # Errors
///
/// When the body is not what its headers say, or decodes to over `limit` bytes.
pub(super) fn decoded(
    mut headers: HeaderMap,
    body: Vec<u8>,
    limit: usize,
) -> Result<(HeaderMap, Vec<u8>), String> {
    let named: Vec<String> = headers
        .get_all(CONTENT_ENCODING)
        .iter()
        .flat_map(|value| value.as_bytes().split(|&b| b == b','))
        .map(|name| String::from_utf8_lossy(name).trim().to_ascii_lowercase())
        .collect();
    let known = |name: &String| matches!(name.as_str(), "gzip" | "x-gzip" | "deflate" | "identity");
    if named.is_empty() || named.len() > MAX_ENCODINGS || !named.iter().all(known) {
        return Ok((headers, body));
    }
    headers.remove(CONTENT_ENCODING);
    headers.remove(CONTENT_LENGTH);
    let mut body = body;
    // The last one named was the last applied.
    for name in named.iter().rev() {
        if name != "identity" && !body.is_empty() {
            body = inflate(name, &body, limit)?;
        }
    }
    Ok((headers, body))
}

fn inflate(encoding: &str, body: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    // One byte more than allowed tells too much from just enough.
    let read = |decoder: &mut dyn Read| {
        let mut out = Vec::new();
        let cap = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
        match decoder.take(cap).read_to_end(&mut out) {
            Ok(_) if out.len() > limit => Err("response body too large".to_owned()),
            Ok(_) => Ok(out),
            Err(error) => Err(format!("response body is not {encoding}: {error}")),
        }
    };
    if encoding != "deflate" {
        return read(&mut MultiGzDecoder::new(body));
    }
    // Meant to be zlib, and sent bare by enough servers. The zlib header sums
    // to a multiple of 31.
    let zlib = matches!(body, [a, b, ..] if a & 0x0f == 8 && (u32::from(*a) * 256 + u32::from(*b)) % 31 == 0);
    if zlib {
        read(&mut ZlibDecoder::new(body))
    } else {
        read(&mut DeflateDecoder::new(body))
    }
}

/// A compact mitmproxy-style log line. No `status` means the request phase; no
/// `duration_ms` renders as `?`. The line is written to terminals, so anything
/// in `method` or `url` that is not printable ASCII is percent-encoded.
#[must_use]
pub fn format_log_line(
    method: &str,
    url: &str,
    status: Option<u16>,
    duration_ms: Option<f64>,
    body_size: usize,
) -> String {
    let size = human_size(body_size);
    let (method, url) = (printable(method.as_bytes()), printable(url.as_bytes()));
    let Some(status) = status else {
        return format!("\u{2192} {method} {url} ({size})");
    };
    let warn = if status >= 500 { " \u{26a0}" } else { "" };
    let duration = duration_ms.map_or_else(|| "?".to_owned(), |ms| format!("{ms:.0}ms"));
    format!("\u{2190} {status} {method} {url} ({duration}, {size}){warn}")
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;

    use super::*;

    fn section(name: &str, want: usize) -> Vec<Value> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_inspect_golden.json"
        );
        let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let rows = golden[name].as_array().unwrap().clone();
        assert_eq!(rows.len(), want, "{name}");
        rows
    }

    #[test]
    fn log_lines_golden() {
        for row in section("log_lines", 10) {
            let text = |key: &str| row[key].as_str().unwrap();
            let line = format_log_line(text("method"), text("url"), Some(200), Some(1.0), 0);
            assert_eq!(line, row["line"], "{}", row["name"]);
        }
    }

    #[test]
    fn request_paths_golden() {
        let mut only_decoded = 0;
        for row in section("request_paths", 11) {
            // hyper always has the path as sent, so there is nothing here that
            // could take the decoded one.
            let Some(raw) = row["raw"].as_str() else {
                only_decoded += 1;
                continue;
            };
            // Latin-1 text, a character a byte.
            let raw: Vec<u8> = raw.chars().map(|c| u8::try_from(c).unwrap()).collect();
            assert_eq!(printable(&raw), row["forwarded"], "{}", row["name"]);
        }
        assert_eq!(only_decoded, 4);
    }

    #[test]
    fn request_headers_golden() {
        for row in section("request_headers", 4) {
            let headers: BTreeMap<String, Vec<u8>> = row["headers"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| (name.clone(), value.as_str().unwrap().into()))
                .collect();
            let forwarded = forwarded_request_headers(&headers, &HopByHop(Vec::new())).unwrap();
            let want = row["forwarded"].as_object().unwrap();
            assert_eq!(forwarded.len(), want.len(), "{}", row["name"]);
            for (name, value) in want {
                assert_eq!(forwarded[name.as_str()], *value.as_str().unwrap());
            }
        }
    }

    /// `body` as a response with that `Content-Encoding`.
    fn decode(encoding: &'static str, body: &[u8], limit: usize) -> Result<Vec<u8>, String> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
        headers.insert(CONTENT_LENGTH, body.len().into());
        let (headers, body) = decoded(headers, body.to_vec(), limit)?;
        assert_eq!(headers.is_empty(), encoding != "br", "{encoding}");
        Ok(body)
    }

    #[test]
    fn a_body_is_decoded_within_bounds() {
        let plain = vec![b'z'; 1000];
        let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
        gzip.write_all(&plain).unwrap();
        let gzip = gzip.finish().unwrap();
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::best());
        zlib.write_all(&gzip).unwrap();
        let both = zlib.finish().unwrap();
        let mut bare = DeflateEncoder::new(Vec::new(), Compression::best());
        bare.write_all(&plain).unwrap();
        let bare = bare.finish().unwrap();
        for (encoding, body) in [
            ("gzip", &gzip),
            ("X-GZIP", &gzip),
            ("identity", &plain),
            ("gzip, deflate", &both),
            ("deflate", &bare),
        ] {
            assert_eq!(decode(encoding, body, 1000).unwrap(), plain, "{encoding}");
        }
        assert_eq!(decode("br", b"as sent", 9).unwrap(), b"as sent");
        assert_eq!(decode("gzip", b"", 9).unwrap(), b"");
        assert!(decode("gzip", &gzip, 999).is_err());
        assert!(decode("gzip", b"no gzip", 999).is_err());
    }
}
