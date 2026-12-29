// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where session webhooks may be delivered (Go `server_egress_webhook.go`,
//! Python `webhooks.py`; the rules are `conformance/EGRESS_GUARD.md`).
//!
//! Whoever may change a session chooses the URL, and the server fetches it. So
//! only addresses on the internet are allowed, and loopback where the server
//! itself listens on loopback only or is configured to.

use std::net::IpAddr;
use std::time::Duration;

use url::Url;

use crate::serverauth::{assert_ip_allowed, names_a_host, Egress, NoRoute, Route};

/// The longest URL accepted, in bytes.
const MAX_URL_BYTES: usize = 8192;

/// A destination that may not be used. The messages are the reference's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(in crate::server) enum Refused {
    #[error("webhook url must use http or https")]
    Scheme,
    #[error("webhook url must include a host")]
    NoHost,
    #[error("webhook url is invalid")]
    Invalid,
    #[error("webhook url host is not allowed")]
    Host,
    #[error("webhook url host could not be resolved")]
    Unresolved,
}

impl From<NoRoute> for Refused {
    fn from(error: NoRoute) -> Self {
        match error {
            NoRoute::NoHost => Self::NoHost,
            NoRoute::Blocked => Self::Host,
            NoRoute::Unresolved => Self::Unresolved,
        }
    }
}

/// Decides about destinations.
pub(in crate::server) struct WebhookGuard {
    pub(in crate::server) egress: Egress,
    /// Whether loopback may be used at all.
    pub(in crate::server) allow_loopback: bool,
}

impl WebhookGuard {
    fn is_allowed(&self, address: IpAddr) -> bool {
        if is_loopback(address) {
            self.allow_loopback
        } else {
            assert_ip_allowed(&address.to_string(), true).is_ok()
        }
    }

    /// Checks `url`. Every address must be allowed, and be found within `limit`.
    pub(super) async fn check(&self, url: &str, limit: Duration) -> Result<(), Refused> {
        let is_allowed = |address| self.is_allowed(address);
        let parsed = parse(url)?;
        let checked = self.egress.check(url, &parsed, limit, is_allowed).await;
        Ok(checked.map(drop)?)
    }

    /// The same, returning the way there.
    pub(in crate::server) async fn route(
        &self,
        url: &str,
        limit: Duration,
    ) -> Result<Route, Refused> {
        let is_allowed = |address| self.is_allowed(address);
        let parsed = parse(url)?;
        Ok(self.egress.route(url, parsed, limit, is_allowed).await?)
    }
}

/// Reads a URL as the HTTP client reads it, so that the host checked is the
/// one connected to. The parser would supply slashes that are missing, which
/// the reference takes for a missing host.
fn parse(text: &str) -> Result<Url, Refused> {
    let (scheme, _) = text.split_once(':').ok_or(Refused::Scheme)?;
    if !["http", "https"].contains(&scheme.to_ascii_lowercase().as_str()) {
        return Err(Refused::Scheme);
    }
    if !names_a_host(text) {
        return Err(Refused::NoHost);
    }
    if text.len() > MAX_URL_BYTES {
        return Err(Refused::Invalid);
    }
    let url = Url::parse(text).map_err(|error| match error {
        url::ParseError::EmptyHost => Refused::NoHost,
        _ => Refused::Invalid,
    })?;
    if url.port() == Some(0) {
        return Err(Refused::Invalid);
    }
    Ok(url)
}

/// Whether an address is this machine's own. Of the IPv6 forms that hold an
/// IPv4 address only the mapped one reaches it; the others are internal.
pub(super) fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}
