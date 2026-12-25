// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The way a webhook request leaves (`conformance/EGRESS_GUARD.md`).
//!
//! A name is resolved once, all its addresses are checked, and the request goes
//! to those: a second answer would be one nobody checked. Every client that
//! follows a [`Route`] is built in [`outbound`](super::outbound).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use url::{Host, Url};

use super::egress::{
    is_metadata_address, loggable_url, names_a_host, EgressError, Resolver,
    EGRESS_RESOLVE_TIMEOUT_S,
};
use crate::pycompat::str_repr;

/// The one name that means cloud metadata without being resolved.
const METADATA_HOST: &str = "metadata.google.internal";

/// How requests to webhooks leave this machine.
#[derive(Clone)]
pub struct Egress {
    resolver: Arc<dyn Resolver>,
}

impl fmt::Debug for Egress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Egress").finish_non_exhaustive()
    }
}

/// A checked destination and where to connect to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) url: Url,
    /// All of them were checked. Connect to these, in order.
    pub(crate) addresses: Vec<IpAddr>,
}

/// Why there is no way to a destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoRoute {
    /// The URL has no host.
    NoHost,
    /// The host is one no request may go to.
    Blocked,
    /// The host has no address, or none was found in time.
    Unresolved,
}

impl Egress {
    /// Straight to the addresses that `resolver` finds.
    #[must_use]
    pub fn direct(resolver: Arc<dyn Resolver>) -> Self {
        Self { resolver }
    }

    /// The way to `url`, if `is_allowed` holds for every address of its host.
    /// Finding them may take `limit`.
    pub(crate) async fn route(
        &self,
        url: Url,
        limit: Duration,
        is_allowed: impl Fn(IpAddr) -> bool,
    ) -> Result<Route, NoRoute> {
        let addresses = match url.host() {
            None => return Err(NoRoute::NoHost),
            Some(Host::Ipv4(ip)) => vec![ip.into()],
            Some(Host::Ipv6(ip)) => vec![ip.into()],
            Some(Host::Domain(name)) => self.addresses_of(name, limit).await?,
        };
        if addresses.iter().all(|address| is_allowed(*address)) {
            Ok(Route { url, addresses })
        } else {
            Err(NoRoute::Blocked)
        }
    }

    async fn addresses_of(&self, name: &str, limit: Duration) -> Result<Vec<IpAddr>, NoRoute> {
        // The parser has put the name in lower case.
        let bare = name.trim_end_matches('.');
        if bare == METADATA_HOST {
            return Err(NoRoute::Blocked);
        }
        if bare == "localhost" || bare.ends_with(".localhost") {
            // Loopback by definition (RFC 6761), whatever a resolver says.
            return Ok(vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]);
        }
        match tokio::time::timeout(limit, self.resolver.resolve(name)).await {
            Ok(Ok(addresses)) if !addresses.is_empty() => Ok(addresses),
            _ => Err(NoRoute::Unresolved),
        }
    }

    /// The way to a webhook the operator configured. Internal hosts are
    /// allowed, as a policy engine is often one; metadata services are not.
    pub(crate) async fn operator_route(&self, url: &str) -> Result<Route, EgressError> {
        // Read as the HTTP client reads it, so the host checked is the one used.
        let parsed = Url::parse(url).ok().filter(|_| names_a_host(url));
        let limit = Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S);
        let found = match parsed {
            Some(parsed) => {
                let is_allowed = |address| !is_metadata_address(address);
                self.route(parsed, limit, is_allowed).await
            }
            None => Err(NoRoute::NoHost),
        };
        found.map_err(|error| {
            let target = str_repr(&loggable_url(url));
            EgressError::Blocked(match error {
                NoRoute::NoHost => format!("webhook target {target} has no host"),
                NoRoute::Blocked => {
                    format!("webhook target {target} resolves to a blocked metadata address")
                }
                NoRoute::Unresolved => format!("webhook target {target} could not be resolved"),
            })
        })
    }
}

/// Checks that a webhook the operator configured can be reached by `egress`,
/// and is no metadata service.
///
/// # Errors
///
/// An address is blocked, the name does not resolve, or the URL has no host.
pub async fn assert_webhook_target_allowed(url: &str, egress: &Egress) -> Result<(), EgressError> {
    egress.operator_route(url).await.map(drop)
}
