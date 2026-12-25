// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an inspected exchange looks like to an operator. Port of
//! `provide.uterm.tunnel.http_proxy`.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{Map, Value};

/// Largest body echoed inline.
pub const BODY_MAX_BYTES: usize = 256 * 1024;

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

/// Control characters as `\xNN`: the line is written to terminals, and its
/// method and URL come from whoever made the request.
fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// A compact mitmproxy-style log line. No `status` means the request phase; no
/// `duration_ms` renders as `?`. Control characters are escaped.
#[must_use]
pub fn format_log_line(
    method: &str,
    url: &str,
    status: Option<u16>,
    duration_ms: Option<f64>,
    body_size: usize,
) -> String {
    let size = human_size(body_size);
    let (method, url) = (printable(method), printable(url));
    let Some(status) = status else {
        return format!("\u{2192} {method} {url} ({size})");
    };
    let warn = if status >= 500 { " \u{26a0}" } else { "" };
    let duration = duration_ms.map_or_else(|| "?".to_owned(), |ms| format!("{ms:.0}ms"));
    format!("\u{2190} {status} {method} {url} ({duration}, {size}){warn}")
}
