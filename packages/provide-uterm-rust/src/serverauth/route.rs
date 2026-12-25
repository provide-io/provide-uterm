// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The way a webhook request leaves (`conformance/EGRESS_GUARD.md`).
//!
//! A name is resolved once, all its addresses are checked, and the request goes
//! to those: a second answer would be one nobody checked. Every client that
//! follows a [`Route`] is built in [`outbound`](super::outbound).

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use url::{Host, Url};

use super::egress::{
    addresses_in_host, is_localhost, is_metadata_address, is_this_machine, names_a_host,
    EgressError, Resolver, EGRESS_RESOLVE_TIMEOUT_S, LOCALHOST, METADATA_HOST,
};
use crate::pycompat::{display_url, str_repr};
use crate::serverconfig::EgressProxy;

/// How requests to webhooks leave this machine.
#[derive(Clone)]
pub struct Egress {
    resolver: Arc<dyn Resolver>,
    proxy: Option<EgressProxy>,
}

impl fmt::Debug for Egress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Egress");
        shown.field("proxy", &self.proxy).finish_non_exhaustive()
    }
}

/// A checked destination and the way there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) url: Url,
    pub(crate) way: Way,
}

/// Where to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Way {
    /// The addresses to connect to, in order. All of them were checked. There
    /// are none when the proxy has none, and the request then fails.
    pub(crate) addresses: Vec<IpAddr>,
    /// The proxy they are of; otherwise they are the destination's.
    pub(crate) proxy: Option<EgressProxy>,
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
        Self::new(resolver, None)
    }

    /// Through `proxy`, if there is one. The names of webhooks are then left to
    /// it, and only its own is resolved.
    #[must_use]
    pub fn new(resolver: Arc<dyn Resolver>, proxy: Option<EgressProxy>) -> Self {
        Self { resolver, proxy }
    }

    /// The same for what does not go through a proxy.
    #[cfg_attr(mutation_slice, allow(dead_code))]
    pub(crate) fn without_proxy(&self) -> Self {
        Self::direct(Arc::clone(&self.resolver))
    }

    /// The way to `url`, which was read from `text`, if `is_allowed` holds for
    /// every address of its host. Finding them may take `limit`.
    pub(crate) async fn route(
        &self,
        text: &str,
        url: Url,
        limit: Duration,
        is_allowed: impl Fn(IpAddr) -> bool,
    ) -> Result<Route, NoRoute> {
        let direct = self.check(text, &url, limit, is_allowed).await?;
        let way = match (direct, &self.proxy) {
            (Some(addresses), _) => Way {
                addresses,
                proxy: None,
            },
            (None, proxy) => self.way_to(proxy.clone()).await,
        };
        Ok(Route { url, way })
    }

    /// Checks a destination. Gives the addresses to connect to, or `None` if
    /// they are those of the proxy.
    pub(crate) async fn check(
        &self,
        text: &str,
        url: &Url,
        limit: Duration,
        is_allowed: impl Fn(IpAddr) -> bool,
    ) -> Result<Option<Vec<IpAddr>>, NoRoute> {
        let host = url.host().ok_or(NoRoute::NoHost)?;
        let addresses = match (host, &self.proxy) {
            (host, Some(_)) => written_addresses(text, &host).ok_or(NoRoute::Blocked)?,
            (Host::Ipv4(ip), None) => vec![ip.into()],
            (Host::Ipv6(ip), None) => vec![ip.into()],
            (Host::Domain(name), None) => self.addresses_of(name, limit).await?,
        };
        if !addresses.iter().all(|address| is_allowed(*address)) {
            return Err(NoRoute::Blocked);
        }
        // Loopback means this machine, not the proxy's.
        let is_direct = self.proxy.is_none() || addresses.iter().copied().any(is_this_machine);
        Ok(is_direct.then_some(addresses))
    }

    async fn addresses_of(&self, name: &str, limit: Duration) -> Result<Vec<IpAddr>, NoRoute> {
        // The parser has put the name in lower case.
        let bare = name.trim_end_matches('.');
        if bare == METADATA_HOST {
            return Err(NoRoute::Blocked);
        }
        if is_localhost(bare) {
            return Ok(LOCALHOST.to_vec());
        }
        match tokio::time::timeout(limit, self.resolver.resolve(name)).await {
            Ok(Ok(addresses)) if !addresses.is_empty() => Ok(addresses),
            _ => Err(NoRoute::Unresolved),
        }
    }

    /// The way through the proxy. That it cannot be found is no fault of the
    /// destination, so it is left to the connection to fail.
    async fn way_to(&self, proxy: Option<EgressProxy>) -> Way {
        let host = proxy.as_ref().map(EgressProxy::host).unwrap_or_default();
        let limit = Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S);
        let found = match addresses_in_host(host) {
            Some(found) if !found.is_empty() => Ok(found),
            _ => self.addresses_of(host, limit).await,
        };
        let mut addresses = found.unwrap_or_default();
        if addresses.iter().copied().any(is_metadata_address) {
            addresses.clear();
        }
        Way { addresses, proxy }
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
                self.route(url, parsed, limit, is_allowed).await
            }
            None => Err(NoRoute::NoHost),
        };
        found.map_err(|error| {
            let target = str_repr(&display_url(url));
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

/// The addresses that the host in `text` means without asking DNS, if whoever
/// is given the name reads it as the parser did; `None` if they might not.
fn written_addresses(text: &str, parsed: &Host<&str>) -> Option<Vec<IpAddr>> {
    let (_, rest) = text.split_once("//")?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let address = authority.rsplit('@').next()?;
    let host = match address.strip_prefix('[') {
        Some(address) => address.split(']').next()?,
        None => address.split(':').next()?,
    };
    let addresses = addresses_in_host(host)?;
    let is_same = match parsed {
        Host::Domain(name) => host.eq_ignore_ascii_case(name),
        Host::Ipv4(ip) => addresses == [IpAddr::V4(*ip)],
        Host::Ipv6(ip) => addresses == [IpAddr::V6(*ip)],
    };
    is_same.then_some(addresses)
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
