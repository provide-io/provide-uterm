// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which addresses a connector may reach. Python's
//! `provide.uterm.server.egress`, for connectors.
//!
//! A cloud's metadata service is never a terminal, so its addresses are
//! refused always. Internal addresses are refused only when the server is told
//! to: reaching an internal host is what a connector is for, unless its users
//! are strangers. An IPv4 address inside an IPv6 one is judged as itself.
//!
//! The lists are the Go port's, themselves `CPython`'s `is_private`,
//! `is_loopback`, `is_link_local`, `is_multicast`, `is_unspecified` and
//! `is_reserved` together, plus carrier-grade NAT.

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use thiserror::Error;

use crate::pycompat::str_repr;

/// How long a name may take to resolve before its target is refused.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);

const METADATA: [IpAddr; 3] = [
    IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
    IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)),
];

/// Network and prefix length.
const INTERNAL_V4: [(Ipv4Addr, u32); 14] = [
    (Ipv4Addr::UNSPECIFIED, 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// The only IPv6 space assigned to the public.
const GLOBAL_V6: (Ipv6Addr, u32) = (Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);
/// The parts of it that are not.
const INTERNAL_V6: [(Ipv6Addr, u32); 3] = [
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

/// Why a target or a peer was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EgressBlocked {
    /// The connection reached such an address.
    #[error("connector peer {} is a blocked {kind} address", str_repr(.address))]
    Peer {
        /// The address, as given.
        address: String,
        /// Which kind of address it is.
        kind: BlockedKind,
    },
    /// The host is, or resolves to, such an address.
    #[error("connector target {} resolves to a blocked {kind} address", str_repr(.host))]
    Target {
        /// The host, as given.
        host: String,
        /// Which kind of address it has.
        kind: BlockedKind,
    },
    /// The host has no address, or none in time.
    #[error("could not resolve connector host {}", str_repr(.0))]
    Unresolved(String),
    /// The peer's address is not an address.
    #[error("connector peer {} is not an IP address", str_repr(.0))]
    Malformed(String),
}

/// What makes an address off limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedKind {
    /// A cloud's metadata service.
    Metadata,
    /// Not on the public internet.
    Internal,
}

impl std::fmt::Display for BlockedKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Metadata => "metadata",
            Self::Internal => "internal",
        })
    }
}

pub(super) fn within_v4(ip: Ipv4Addr, (net, prefix): (Ipv4Addr, u32)) -> bool {
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    ip.to_bits() & mask == net.to_bits() & mask
}

pub(super) fn within_v6(ip: Ipv6Addr, (net, prefix): (Ipv6Addr, u32)) -> bool {
    let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
    ip.to_bits() & mask == net.to_bits() & mask
}

/// The IPv4 address an IPv6 one leads to: IPv4-mapped, 6to4, NAT64 or the
/// deprecated IPv4-compatible form.
pub(super) fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let v4 = |high: u16, low: u16| Ipv4Addr::from_bits(u32::from(high) << 16 | u32::from(low));
    match ip.segments() {
        [0x2002, high, low, ..] => Some(v4(high, low)),
        [0, 0, 0, 0, 0, 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            Some(v4(high, low))
        }
        // Neither `::` nor `::1`.
        [0, 0, 0, 0, 0, 0, high, low] if high != 0 || low > 1 => Some(v4(high, low)),
        _ => None,
    }
}

fn classify(ip: IpAddr, block_internal: bool) -> Option<BlockedKind> {
    let ip = match ip {
        IpAddr::V6(v6) => embedded_v4(v6).map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    };
    if METADATA.contains(&ip) {
        return Some(BlockedKind::Metadata);
    }
    let internal = match ip {
        IpAddr::V4(v4) => INTERNAL_V4.iter().any(|&net| within_v4(v4, net)),
        IpAddr::V6(v6) => {
            !within_v6(v6, GLOBAL_V6) || INTERNAL_V6.iter().any(|&net| within_v6(v6, net))
        }
    };
    (block_internal && internal).then_some(BlockedKind::Internal)
}

/// `text` without the blanks and brackets the reference allows around it.
fn bare(text: &str) -> &str {
    text.trim().trim_matches(['[', ']'])
}

/// The address `text` is, if it is one. An IPv6 zone names the interface to go
/// by, not another destination, so it is left out.
pub(super) fn literal(text: &str) -> Option<IpAddr> {
    if let Ok(ip) = text.parse() {
        return Some(ip);
    }
    let (address, zone) = text.split_once('%')?;
    let named = !zone.is_empty() && !zone.contains('%');
    let address = address.parse().ok()?;
    named.then_some(IpAddr::V6(address))
}

/// Checks the address a connection reached.
///
/// # Errors
///
/// [`EgressBlocked`] when it is refused, or is no address.
pub fn check_peer(address: &str, block_internal: bool) -> Result<(), EgressBlocked> {
    let ip = literal(bare(address)).ok_or_else(|| EgressBlocked::Malformed(address.to_owned()))?;
    match classify(ip, block_internal) {
        None => Ok(()),
        Some(kind) => Err(EgressBlocked::Peer {
            address: address.to_owned(),
            kind,
        }),
    }
}

/// Checks a host before it is dialed: every address it has, since any may be
/// the one that answers.
///
/// # Errors
///
/// [`EgressBlocked`] when one is refused, or there is none.
pub async fn check_target(host: &str, block_internal: bool) -> Result<(), EgressBlocked> {
    check_target_with(host, block_internal, |name| async move {
        // The port is only there to be asked for; no connection is made.
        let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
        Ok(found.map(|address| address.ip()).collect())
    })
    .await
}

pub(super) async fn check_target_with<F>(
    host: &str,
    block_internal: bool,
    resolve: impl FnOnce(String) -> F,
) -> Result<(), EgressBlocked>
where
    F: Future<Output = io::Result<Vec<IpAddr>>>,
{
    let name = bare(host);
    let addresses = if let Some(ip) = literal(name) {
        vec![ip]
    } else {
        match tokio::time::timeout(RESOLVE_TIMEOUT, resolve(name.to_owned())).await {
            Ok(Ok(found)) if !found.is_empty() => found,
            _ => return Err(EgressBlocked::Unresolved(host.to_owned())),
        }
    };
    let refused = addresses
        .into_iter()
        .find_map(|ip| classify(ip, block_internal));
    match refused {
        None => Ok(()),
        Some(kind) => Err(EgressBlocked::Target {
            host: host.to_owned(),
            kind,
        }),
    }
}
