// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Paths and URLs in the config.

use ::url::Url;

use super::error::ErrorDetail;
use crate::pycompat::{is_py_space, strip};

const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// Whether a bind host is one of the three loopback spellings. Deliberately
/// not "any loopback address": the reference compares names.
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let host = strip(host).to_lowercase();
    LOOPBACK_HOSTS.contains(&host.as_str())
}

/// Refuses a cleartext `http://` URL unless its host is loopback. These
/// channels carry HMAC secrets, credentials and signing keys.
///
/// The URL is read the way the HTTP client will read it, and a loopback host
/// must also be spelled out: `http://localhost\@elsewhere` and the short
/// forms of `127.0.0.1` are refused as in the reference.
///
/// # Errors
///
/// The reference's message, naming `field`.
pub fn require_secure_url(url: Option<&str>, field: &str) -> Result<(), ErrorDetail> {
    let Some(url) = url.filter(|url| !url.is_empty()) else {
        return Ok(());
    };
    let refused = Err(ErrorDetail::value(format!(
        "{field} must use https:// (cleartext http:// is only allowed for loopback hosts)"
    )));
    let parsed = match Url::parse(url) {
        Ok(parsed) => parsed,
        Err(_) if url.to_ascii_lowercase().starts_with("http://") => return refused,
        Err(_) if url.to_ascii_lowercase().starts_with("https:") => {
            return Err(ErrorDetail::value(format!("{field} is not a valid URL")));
        }
        Err(_) => return Err(ErrorDetail::value(format!("{field} must use http(s)"))),
    };
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if names_loopback(url, &parsed) => Ok(()),
        "http" => refused,
        _ => Err(ErrorDetail::value(format!("{field} must use http(s)"))),
    }
}

fn names_loopback(raw: &str, parsed: &Url) -> bool {
    let host = parsed.host_str().unwrap_or_default();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    (LOOPBACK_HOSTS.contains(&bare) || bare.ends_with(".localhost"))
        && raw.to_ascii_lowercase().contains(host)
        && !raw.contains(|c: char| c == '\\' || c.is_control())
}

/// A mount path with exactly one leading slash and no trailing one.
///
/// The leading run collapses to one slash: the result prefixes links, and
/// `//x` is a protocol-relative URL pointing off-site. Browsers read `\` as
/// `/` and drop tab, CR and LF, so those join the run.
pub(super) fn clean_path(value: &str, fallback: &str) -> String {
    let text = strip(if value.is_empty() { fallback } else { value });
    let text = text.trim_start_matches(['/', '\\', '\t', '\r', '\n']);
    // A trailing slash can hide whitespace until the next config load.
    let text = text.trim_end_matches(|c| c == '/' || is_py_space(c));
    format!("/{text}")
}

/// The prefix a route or link is built on: the root becomes `""`, since
/// `"/" + "/session"` would point off-site.
#[must_use]
pub fn mount_prefix(path: &str) -> &str {
    if path == "/" {
        ""
    } else {
        path
    }
}
