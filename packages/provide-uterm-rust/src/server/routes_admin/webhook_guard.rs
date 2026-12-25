// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where session webhooks may be delivered (Go `server_egress_webhook.go`,
//! Python `webhooks.py`; the rules are `conformance/EGRESS_GUARD.md`).
//!
//! Whoever may change a session chooses the URL, and the server fetches it. So
//! only addresses on the internet are allowed, and loopback where the server
//! itself listens on loopback only or is configured to.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use url::{Host, Url};

use crate::serverauth::{assert_ip_allowed, Resolver, EGRESS_RESOLVE_TIMEOUT_S};

/// The longest URL accepted, in bytes.
const MAX_URL_BYTES: usize = 8192;

/// A destination that may not be used. The messages are the reference's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum Refused {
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

/// A checked destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Destination {
    pub(super) url: Url,
    /// What its host resolved to, all of it checked. Connect to these.
    pub(super) addresses: Vec<IpAddr>,
    /// Whether any address is this machine's own.
    pub(super) loopback: bool,
}

/// Decides about destinations.
pub(super) struct WebhookGuard {
    pub(super) resolver: Arc<dyn Resolver>,
    /// Whether loopback may be used at all.
    pub(super) allow_loopback: bool,
}

impl WebhookGuard {
    /// Resolves and checks `url`. Every address must be allowed.
    pub(super) async fn check(&self, url: &str) -> Result<Destination, Refused> {
        let url = parse(url)?;
        let addresses = match url.host() {
            None => return Err(Refused::NoHost),
            Some(Host::Ipv4(ip)) => vec![IpAddr::V4(ip)],
            Some(Host::Ipv6(ip)) => vec![IpAddr::V6(ip)],
            Some(Host::Domain(name)) => self.addresses_of(name).await?,
        };
        let mut loopback = false;
        for address in &addresses {
            if is_loopback(*address) {
                loopback = true;
            } else if assert_ip_allowed(&address.to_string(), true).is_err() {
                return Err(Refused::Host);
            }
        }
        if loopback && !self.allow_loopback {
            return Err(Refused::Host);
        }
        Ok(Destination {
            url,
            addresses,
            loopback,
        })
    }

    async fn addresses_of(&self, name: &str) -> Result<Vec<IpAddr>, Refused> {
        // The parser has put the name in lower case.
        let bare = name.trim_end_matches('.');
        if bare == "metadata.google.internal" {
            return Err(Refused::Host);
        }
        if bare == "localhost" || bare.ends_with(".localhost") {
            // Loopback by definition (RFC 6761), whatever a resolver says.
            return Ok(vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]);
        }
        let limit = Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S);
        match tokio::time::timeout(limit, self.resolver.resolve(name)).await {
            Ok(Ok(addresses)) if !addresses.is_empty() => Ok(addresses),
            _ => Err(Refused::Unresolved),
        }
    }
}

/// Reads a URL as the HTTP client reads it, so that the host checked is the
/// one connected to. The parser would supply slashes that are missing, which
/// the reference takes for a missing host.
fn parse(text: &str) -> Result<Url, Refused> {
    let (scheme, rest) = text.split_once(':').ok_or(Refused::Scheme)?;
    if !["http", "https"].contains(&scheme.to_ascii_lowercase().as_str()) {
        return Err(Refused::Scheme);
    }
    let authority = rest.strip_prefix("//").ok_or(Refused::NoHost)?;
    if authority.is_empty() || authority.starts_with(['/', '\\', '?', '#']) {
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
fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}
