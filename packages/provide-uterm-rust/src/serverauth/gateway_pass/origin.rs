// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The origin of a server, which is what a pass for it names.

use std::net::Ipv6Addr;
use std::sync::LazyLock;

use regex::Regex;

static URL: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let host = r"\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._-]+";
    let url = format!(r"\A(?i:(https?))://({host})(?::([0-9]{{1,5}}))?(?:/[^?#\s\\]*)?\z");
    Regex::new(&url).ok()
});

/// Why a URL has no origin that a pass could name. It does not quote the URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AudienceError {
    /// It cannot be read, or holds a user, a query or a fragment.
    #[error("must be an http(s) URL without a user, a query or a fragment")]
    Url,
    /// Its address is none.
    #[error("holds an IPv6 address that is none")]
    Address,
    /// Its port is none.
    #[error("holds a port that is none")]
    Port,
}

/// The origin of `url`: lower case, without the port its scheme has anyway, and
/// an IPv6 address in its shortest form.
///
/// # Errors
/// When there is none.
pub fn pass_audience(url: &str) -> Result<String, AudienceError> {
    let parts = URL.as_ref().and_then(|regex| regex.captures(url));
    let parts = parts.ok_or(AudienceError::Url)?;
    let part = |at: usize| parts.get(at).map(|part| part.as_str());
    let scheme = part(1).unwrap_or_default().to_ascii_lowercase();
    let mut host = part(2).unwrap_or_default().to_ascii_lowercase();
    if let Some(address) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        let address: Ipv6Addr = address.parse().map_err(|_| AudienceError::Address)?;
        host = format!("[{address}]");
    }
    let usual = if scheme == "https" { 443 } else { 80 };
    let port = part(3).map_or(Ok(usual), str::parse::<u16>);
    match port {
        Err(_) | Ok(0) => Err(AudienceError::Port),
        Ok(port) if port == usual => Ok(format!("{scheme}://{host}")),
        Ok(port) => Ok(format!("{scheme}://{host}:{port}")),
    }
}

/// Whether a pass may travel to `origin`: over TLS, or not leave this machine.
#[must_use]
pub fn is_safe_origin(origin: &str) -> bool {
    let (scheme, rest) = origin.split_once("://").unwrap_or((origin, ""));
    let is_port = |port: &str| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    let host = match rest.rsplit_once(':') {
        Some((host, port)) if is_port(port) => host,
        _ => rest,
    };
    scheme == "https" || ["localhost", "127.0.0.1", "[::1]"].contains(&host)
}
