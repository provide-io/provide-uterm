// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The URL of a WebSocket upstream.

use std::fmt;
use std::net::Ipv6Addr;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use percent_encoding::percent_decode_str;
use tokio_tungstenite::tungstenite::http::Uri;

use super::config::invalid;
use super::ConnectorError;

const MAX_URL_BYTES: usize = 8 * 1024;
const MASK: &str = "***";

/// A checked URL, its credentials taken out.
pub(super) struct WsUrl {
    /// What to dial: no credentials, no fragment, the scheme in lower case.
    pub(super) dial: String,
    pub(super) host: String,
    pub(super) credentials: Credentials,
    /// What may be shown to a viewer: whatever can hold a secret is masked.
    pub(super) shown: String,
}

/// What a URL says to log in with.
#[derive(PartialEq, Eq)]
pub(super) enum Credentials {
    None,
    /// The `Authorization` header they amount to.
    Basic(String),
    /// A name without a password. The reference builds a connector of such a
    /// URL and fails to dial it.
    Incomplete,
}

/// Neither the query nor the credentials.
impl fmt::Debug for WsUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WsUrl").field(&self.shown).finish()
    }
}

fn wrong(what: &str) -> ConnectorError {
    invalid(format!("websocket connector_config.url {what}"))
}

impl WsUrl {
    /// Reads `url` as Python's `urlsplit` divides one. Errors do not quote it.
    pub(super) fn parse(url: &str) -> Result<Self, ConnectorError> {
        if url.len() > MAX_URL_BYTES {
            return Err(wrong("is too long"));
        }
        let (scheme, rest) = url.split_once(':').unwrap_or_default();
        let lower = scheme.to_ascii_lowercase();
        if lower != "ws" && lower != "wss" {
            return Err(wrong("scheme must be ws or wss"));
        }
        if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(wrong("must not contain blanks or control characters"));
        }
        let no_host = || wrong("must include a host");
        let rest = rest.strip_prefix("//").ok_or_else(no_host)?;
        let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
        let (authority, tail) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let (userinfo, place) = match authority.rsplit_once('@') {
            Some((userinfo, place)) => (Some(userinfo), place),
            None => (None, authority),
        };
        let host = host_of(place)?;
        if host.is_empty() {
            return Err(no_host());
        }
        let dial = format!("{lower}://{place}{tail}");
        dial.parse::<Uri>().map_err(|_| wrong("is not a URL"))?;
        let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
        let mut shown = format!("{lower}://");
        if userinfo.is_some() {
            shown.push_str(MASK);
            shown.push('@');
        }
        shown.push_str(place);
        shown.push_str(path);
        for (mark, secret) in [('?', query), ('#', fragment)] {
            if !secret.is_empty() {
                shown.push(mark);
                shown.push_str(MASK);
            }
        }
        Ok(Self {
            dial,
            host: host.to_owned(),
            credentials: userinfo.map_or(Credentials::None, basic),
            shown,
        })
    }
}

/// The host in `host`, `host:port` or `[v6]:port`, the port being checked.
fn host_of(place: &str) -> Result<&str, ConnectorError> {
    let (host, port) = if let Some(bracketed) = place.strip_prefix('[') {
        let (host, after) = bracketed
            .split_once(']')
            .ok_or_else(|| wrong("has an invalid IPv6 address"))?;
        host.parse::<Ipv6Addr>()
            .map_err(|_| wrong("has an invalid IPv6 address"))?;
        (host, after)
    } else {
        let at = place.find(':').unwrap_or(place.len());
        let (host, after) = place.split_at(at);
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if !host.chars().all(allowed) {
            return Err(wrong("has an invalid host"));
        }
        (host, after)
    };
    let valid = match port.strip_prefix(':') {
        None => port.is_empty(),
        Some(port) => {
            port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port > 0)
        }
    };
    if valid {
        Ok(host)
    } else {
        Err(wrong("has an invalid port"))
    }
}

/// HTTP basic authentication, as Python's `websockets` makes it of a URL's
/// credentials.
fn basic(userinfo: &str) -> Credentials {
    let Some((user, password)) = userinfo.split_once(':') else {
        return Credentials::Incomplete;
    };
    let mut credentials: Vec<u8> = percent_decode_str(user).collect();
    credentials.push(b':');
    credentials.extend(percent_decode_str(password));
    Credentials::Basic(format!("Basic {}", STANDARD.encode(credentials)))
}
