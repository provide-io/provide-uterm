// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The credentials of one request, whatever transport it came over.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;

use axum::http::header::COOKIE;
use axum::http::HeaderMap;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};

use crate::pycompat::strip;

/// The headers, cookies and peer address of a request or a WebSocket upgrade.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AuthRequest {
    headers: BTreeMap<String, Vec<String>>,
    cookies: BTreeMap<String, String>,
    source_ip: Option<IpAddr>,
}

impl AuthRequest {
    /// The credentials in `headers`, sent by the TCP peer `source_ip`. Never
    /// pass an address a header claims.
    #[must_use]
    pub fn from_headers(headers: &HeaderMap, source_ip: Option<IpAddr>) -> Self {
        // HTTP header bytes are Latin-1, as the reference decodes them.
        let text = |bytes: &[u8]| bytes.iter().map(|b| char::from(*b)).collect::<String>();
        let mut request = Self::default();
        for (name, value) in headers {
            request = request.with_header(name.as_str(), &text(value.as_bytes()));
        }
        for value in headers.get_all(COOKIE) {
            request.read_cookies(&text(value.as_bytes()));
        }
        request.source_ip = source_ip.map(|ip| ip.to_canonical());
        request
    }

    /// Adds a header.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        let values = self.headers.entry(name.to_ascii_lowercase()).or_default();
        values.push(value.to_owned());
        self
    }

    /// Adds a cookie, replacing one with the same name.
    #[must_use]
    pub fn with_cookie(mut self, name: &str, value: &str) -> Self {
        self.cookies.insert(name.to_owned(), value.to_owned());
        self
    }

    /// Sets the address of the TCP peer.
    #[must_use]
    pub fn with_source_ip(mut self, source_ip: IpAddr) -> Self {
        self.source_ip = Some(source_ip.to_canonical());
        self
    }

    /// The first header with this name, in any case.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let values = self.headers.get(&name.to_ascii_lowercase())?;
        values.first().map(String::as_str)
    }

    /// Whether a header was sent more than once, so that it has no one value.
    #[must_use]
    pub fn is_ambiguous(&self, name: &str) -> bool {
        self.headers
            .get(&name.to_ascii_lowercase())
            .is_some_and(|values| values.len() > 1)
    }

    /// The cookie with this exact name, trimmed; `None` when blank.
    #[must_use]
    pub fn cookie(&self, name: &str) -> Option<&str> {
        let value = strip(self.cookies.get(name)?);
        (!value.is_empty()).then_some(value)
    }

    /// The TCP peer, with an IPv4-mapped address as plain IPv4.
    #[must_use]
    pub fn source_ip(&self) -> Option<IpAddr> {
        self.source_ip
    }

    /// The headers by lower-case name, first value of each.
    pub(super) fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers
            .iter()
            .filter_map(|(name, values)| Some((name.as_str(), values.first()?.as_str())))
    }

    /// The cookies, untrimmed.
    pub(super) fn cookies(&self) -> impl Iterator<Item = (&str, &str)> {
        self.cookies.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Reads a `Cookie` header the way browsers write one; a later cookie
    /// replaces an earlier one of the same name.
    fn read_cookies(&mut self, header: &str) {
        for part in header.split(';') {
            let (name, value) = part.split_once('=').unwrap_or(("", part));
            let (name, value) = (strip(name), strip(value));
            if !name.is_empty() || !value.is_empty() {
                self.cookies.insert(name.to_owned(), unquote(value));
            }
        }
    }
}

/// Header and cookie values are credentials, so only names are shown.
impl fmt::Debug for AuthRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthRequest")
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("cookies", &self.cookies.keys().collect::<Vec<_>>())
            .field("source_ip", &self.source_ip)
            .finish()
    }
}

/// A cookie carries printable ASCII. The percent sign is the escape, so it is
/// escaped itself.
const NOT_IN_COOKIES: &AsciiSet = &CONTROLS.add(b'%');

/// The text for a name in the principal cookie, whatever characters a token has
/// put in it.
pub(crate) fn name_in_cookie(name: &str) -> String {
    utf8_percent_encode(name, NOT_IN_COOKIES).to_string()
}

/// The name that [`name_in_cookie`] wrote.
pub(super) fn name_from_cookie(text: &str) -> Cow<'_, str> {
    percent_decode_str(text).decode_utf8_lossy()
}

/// Undoes the quoting Python's `http.cookies` gives a value: `\ooo` is a byte
/// in octal and `\x` is `x`.
fn unquote(value: &str) -> String {
    let inner = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
    let Some(inner) = inner else {
        return value.to_owned();
    };
    let mut out = String::with_capacity(inner.len());
    let mut rest = inner.chars();
    while let Some(c) = rest.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let digits: String = rest.clone().take(3).collect();
        let octal = digits.len() == 3 && digits.starts_with(['0', '1', '2', '3']);
        match u8::from_str_radix(&digits, 8) {
            Ok(byte) if octal => {
                out.push(char::from(byte));
                rest = rest.as_str().get(3..).unwrap_or_default().chars();
            }
            // A backslash at the very end stands for itself.
            _ => out.push(rest.next().unwrap_or('\\')),
        }
    }
    out
}

/// The token of an `Authorization: Bearer` header.
#[must_use]
pub fn extract_bearer_token(request: &AuthRequest) -> Option<&str> {
    let authorization = strip(request.header("authorization")?);
    let (scheme, token) = authorization.split_once(' ')?;
    let token = strip(token);
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// Reads an IP address strictly: IPv4 in dotted-quad form without leading
/// zeros, or IPv6 without a zone. An IPv4-mapped IPv6 address is given back
/// as the IPv4 address, which is what a dual-stack listener reports the same
/// peer as.
#[must_use]
pub fn parse_peer_ip(text: &str) -> Option<IpAddr> {
    let ip: IpAddr = strip(text).parse().ok()?;
    Some(ip.to_canonical())
}
