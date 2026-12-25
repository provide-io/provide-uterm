// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where the server may connect to on a user's or an operator's behalf.
//!
//! The metadata services of the cloud providers hand out credentials to
//! whoever asks from the machine, so nothing may ever be sent there. Other
//! internal addresses are what a terminal server is for; a multi-tenant
//! deployment refuses them too.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use url::Url;

use crate::hub::SharedClock;
use crate::pycompat::{str_repr, str_value, strip};
use crate::serverconfig::ConnectorConfig;

/// How long a webhook host's addresses are remembered, in seconds.
pub const EGRESS_DNS_TTL_S: f64 = 60.0;

/// The longest a name may take to resolve, in seconds.
pub const EGRESS_RESOLVE_TIMEOUT_S: u64 = 5;

/// How many host names are remembered at once.
const MAX_CACHED_HOSTS: usize = 1024;

const METADATA_IPS: [IpAddr; 3] = [
    IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
    IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)),
];

/// Python's private, reserved and multicast IPv4 networks, and carrier-grade
/// NAT space, which Python does not count as private.
const INTERNAL_V4: [([u8; 4], u32); 15] = [
    ([0, 0, 0, 0], 8),
    ([10, 0, 0, 0], 8),
    ([100, 64, 0, 0], 10),
    ([127, 0, 0, 0], 8),
    ([169, 254, 0, 0], 16),
    ([172, 16, 0, 0], 12),
    ([192, 0, 0, 0], 24),
    ([192, 0, 2, 0], 24),
    ([192, 168, 0, 0], 16),
    ([198, 18, 0, 0], 15),
    ([198, 51, 100, 0], 24),
    ([203, 0, 113, 0], 24),
    ([224, 0, 0, 0], 4),
    ([240, 0, 0, 0], 4),
    ([255, 255, 255, 255], 32),
];

/// The anycast addresses inside 192.0.0.0/24 that are on the internet.
const PUBLIC_V4: [Ipv4Addr; 2] = [Ipv4Addr::new(192, 0, 0, 9), Ipv4Addr::new(192, 0, 0, 10)];

/// Inside `2000::/3`, the global unicast space, Python's private networks. All
/// of the rest of the IPv6 space is private, reserved or multicast.
const INTERNAL_V6: [([u16; 3], u32); 4] = [
    ([0x2001, 0, 0], 23),
    ([0x2001, 0x0db8, 0], 32),
    ([0x2002, 0, 0], 16),
    ([0x3fff, 0, 0], 20),
];

/// The networks inside `2001::/23` that are on the internet.
const PUBLIC_V6: [([u16; 8], u32); 6] = [
    ([0x2001, 1, 0, 0, 0, 0, 0, 1], 128),
    ([0x2001, 1, 0, 0, 0, 0, 0, 2], 128),
    ([0x2001, 3, 0, 0, 0, 0, 0, 0], 32),
    ([0x2001, 4, 0x0112, 0, 0, 0, 0, 0], 48),
    ([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28),
    ([0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28),
];

/// A target that may not be connected to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EgressError {
    /// The address, or one the name resolves to, is blocked, or the name does
    /// not resolve.
    #[error("{0}")]
    Blocked(String),
    /// A peer address that is not an IP address.
    #[error("{} is not an IP address", str_repr(.0))]
    NotAnAddress(String),
}

fn blocked<T>(message: String) -> Result<T, EgressError> {
    Err(EgressError::Blocked(message))
}

/// Resolves host names.
#[async_trait]
pub trait Resolver: Send + Sync {
    /// Every address of `host`.
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>>;
}

/// The operating system's resolver.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((host, 0)).await?;
        Ok(found.map(|socket| socket.ip()).collect())
    }
}

type HostCache = HashMap<String, (f64, Vec<IpAddr>)>;

/// Remembers what another resolver found for [`EGRESS_DNS_TTL_S`]: webhooks
/// are consulted on every message. Failures are not remembered.
pub struct CachingResolver {
    inner: Arc<dyn Resolver>,
    clock: SharedClock,
    cache: Mutex<HostCache>,
}

impl CachingResolver {
    /// A cache in front of `inner`.
    #[must_use]
    pub fn new(inner: Arc<dyn Resolver>, clock: SharedClock) -> Self {
        Self {
            inner,
            clock,
            cache: Mutex::new(HashMap::new()),
        }
    }
}

impl fmt::Debug for CachingResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachingResolver").finish_non_exhaustive()
    }
}

#[async_trait]
impl Resolver for CachingResolver {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        let now = self.clock.monotonic();
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.retain(|_, (at, _)| now - *at < EGRESS_DNS_TTL_S);
            if let Some((_, addresses)) = cache.get(host) {
                return Ok(addresses.clone());
            }
        }
        let addresses = self.inner.resolve(host).await?;
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() < MAX_CACHED_HOSTS {
            cache.insert(host.to_owned(), (now, addresses.clone()));
        }
        Ok(addresses)
    }
}

/// The addresses of a host; none when it does not resolve in time.
async fn addresses_of(host: &str, resolver: &dyn Resolver) -> Vec<IpAddr> {
    if let Ok(literal) = host.parse::<IpAddr>() {
        return vec![literal];
    }
    let limit = Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S);
    match tokio::time::timeout(limit, resolver.resolve(host)).await {
        Ok(Ok(addresses)) => addresses,
        _ => Vec::new(),
    }
}

/// The IPv4 address an IPv6 address stands for, in any of the ways that
/// reach it: IPv4-mapped, 6to4, NAT64's `64:ff9b::/96` and the old
/// IPv4-compatible form. `::` and `::1` are themselves.
fn embedded_ipv4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let low = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        Ipv4Addr::new(a, b, c, d)
    };
    match ip.segments() {
        [0, 0, 0, 0, 0, 0, 0, 0 | 1] => None,
        [0x2002, a, b, ..]
        | [0x64, 0xff9b, 0, 0, 0, 0, a, b]
        | [0, 0, 0, 0, 0, 0 | 0xffff, a, b] => Some(low(a, b)),
        _ => None,
    }
}

/// The address a connection to `ip` would reach.
fn effective(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => embedded_ipv4(v6).map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// Whether two addresses agree in their first `length` bits of `width`.
fn same_network(left: u128, right: u128, length: u32, width: u32) -> bool {
    (left ^ right)
        .checked_shr(width.saturating_sub(length))
        .unwrap_or(0)
        == 0
}

fn is_internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let bits = u128::from(u32::from(ip));
            !PUBLIC_V4.contains(&ip)
                && INTERNAL_V4.iter().any(|(network, length)| {
                    let network = u128::from(u32::from(Ipv4Addr::from(*network)));
                    same_network(bits, network, *length, 32)
                })
        }
        IpAddr::V6(ip) => {
            let bits = u128::from(ip);
            let is_global = same_network(
                bits,
                u128::from(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0)),
                3,
                128,
            );
            let is_public = PUBLIC_V6.iter().any(|(network, length)| {
                same_network(bits, u128::from(Ipv6Addr::from(*network)), *length, 128)
            });
            let is_private = INTERNAL_V6.iter().any(|([a, b, c], length)| {
                let network = Ipv6Addr::new(*a, *b, *c, 0, 0, 0, 0, 0);
                same_network(bits, u128::from(network), *length, 128)
            });
            !is_global || (is_private && !is_public)
        }
    }
}

/// Applies the policy to one address. `subject` starts the message, such as
/// `connector peer '10.0.0.1' is a`.
fn check_address(ip: IpAddr, block_private: bool, subject: &str) -> Result<(), EgressError> {
    if is_metadata_address(ip) {
        return blocked(format!("{subject} blocked metadata address"));
    }
    if block_private && is_internal(effective(ip)) {
        return blocked(format!("{subject} blocked internal address"));
    }
    Ok(())
}

/// The one name that means cloud metadata without being resolved.
pub(super) const METADATA_HOST: &str = "metadata.google.internal";

/// Whether a name is loopback by definition (RFC 6761), whatever a resolver
/// says about it.
pub(super) fn is_localhost(name: &str) -> bool {
    name == "localhost" || name.ends_with(".localhost")
}

/// `localhost`, in the order it is dialled.
pub(super) const LOCALHOST: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

/// The addresses that a host, as written in a URL, means without asking DNS.
/// None for any other name, which somebody else is going to resolve.
///
/// `None` for the metadata service's name, and for a host that others could
/// read as an address that is not seen here: the numeric spellings of IPv4
/// (`127.1`, `0x7f.1`), and digits and dots that are not ASCII or are
/// percent-encoded.
pub(crate) fn addresses_in_host(host: &str) -> Option<Vec<IpAddr>> {
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if is_localhost(&name) {
        return Some(LOCALHOST.to_vec());
    }
    if let Ok(address) = name.parse() {
        return Some(vec![address]);
    }
    let is_label = |label: &str| {
        let is_usual = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        !label.is_empty() && label.chars().all(is_usual)
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    let is_number = match last.strip_prefix("0x") {
        Some(digits) => digits.chars().all(|c| c.is_ascii_hexdigit()),
        None => last.chars().all(|c| c.is_ascii_digit()),
    };
    let is_name = name != METADATA_HOST && name.split('.').all(is_label) && !is_number;
    is_name.then(Vec::new)
}

/// Whether a connection to the address stays on this machine. One to the
/// unspecified address does.
pub(super) fn is_this_machine(ip: IpAddr) -> bool {
    let ip = effective(ip);
    ip.is_loopback() || ip.is_unspecified()
}

/// Whether an address, in whatever wrapper, is a metadata service.
pub(crate) fn is_metadata_address(ip: IpAddr) -> bool {
    METADATA_IPS.contains(&effective(ip))
}

/// The URL as it may be logged: without user, password, query and fragment.
pub(super) fn loggable_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    let Ok(parsed) = Url::parse(url) else {
        return "<invalid URL>".to_owned();
    };
    let hides = !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some();
    if hides {
        let host = parsed.host_str().unwrap_or_default();
        let port = parsed
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        format!("{}://{host}{port}{}", parsed.scheme(), parsed.path())
    } else {
        url.to_owned()
    }
}

/// Whether a host follows the `//` of a URL. The parser takes the path of
/// `https:///decide` for one, and supplies slashes that are missing.
pub(crate) fn names_a_host(url: &str) -> bool {
    let authority = url
        .split_once(':')
        .and_then(|(_, rest)| rest.strip_prefix("//"));
    authority.is_some_and(|text| !text.is_empty() && !text.starts_with(['/', '\\', '?', '#']))
}

/// Checks the address a connector did reach, before any data flows. This is
/// what catches a name that resolved differently a moment earlier.
///
/// # Errors
///
/// The address is blocked, or is not an IP address.
pub fn assert_ip_allowed(ip: &str, block_private: bool) -> Result<(), EgressError> {
    let bare = strip(ip).trim_matches(['[', ']']);
    // The zone of a link-local address is not part of where it is.
    let bare = bare.split_once('%').map_or(bare, |(address, _)| address);
    let address = bare
        .parse()
        .map_err(|_| EgressError::NotAnAddress(ip.to_owned()))?;
    let subject = format!("connector peer {} is a", str_repr(ip));
    check_address(address, block_private, &subject)
}

/// Checks a connector's host: metadata services are always refused, other
/// internal addresses only with `block_private`.
///
/// # Errors
///
/// An address is blocked, or the name does not resolve.
pub async fn assert_connector_target_allowed(
    host: &str,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<(), EgressError> {
    connector_addresses(host, block_private, resolver)
        .await
        .map(drop)
}

/// The same, returning the addresses that were checked. Connect to these: the
/// name could resolve to others when asked again.
pub(crate) async fn connector_addresses(
    host: &str,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Vec<IpAddr>, EgressError> {
    let addresses = addresses_of(strip(host).trim_matches(['[', ']']), resolver).await;
    if addresses.is_empty() {
        return blocked(format!(
            "could not resolve connector host {}",
            str_repr(host)
        ));
    }
    let subject = format!("connector target {} resolves to a", str_repr(host));
    for address in &addresses {
        check_address(*address, block_private, &subject)?;
    }
    Ok(addresses)
}

/// Checks the target in a session's connector settings. Connectors without a
/// target, such as a local shell, pass.
///
/// # Errors
///
/// The settings name no usable target, or a blocked one.
pub async fn assert_session_egress_allowed(
    connector_type: &str,
    connector_config: &ConnectorConfig,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<(), EgressError> {
    let setting = |name: &str| connector_config.get(name).filter(|value| !value.is_null());
    match connector_type {
        "ssh" if setting("client_key_path").is_some() => {
            blocked("ssh connector_config.client_key_path is not supported".to_owned())
        }
        "ssh" | "telnet" => match setting("host").map(str_value) {
            Some(host) => assert_connector_target_allowed(&host, block_private, resolver).await,
            None => Ok(()),
        },
        "websocket" => {
            let host = websocket_host(setting("url"))?;
            assert_connector_target_allowed(&host, block_private, resolver).await
        }
        _ => Ok(()),
    }
}

fn websocket_host(url: Option<&Value>) -> Result<String, EgressError> {
    let Some(url) = url.map(str_value) else {
        return blocked("websocket connector requires connector_config.url".to_owned());
    };
    let parsed = Url::parse(&url).ok();
    match parsed.as_ref() {
        Some(url) if matches!(url.scheme(), "ws" | "wss") => {}
        // `ws://` alone does not parse, and is about the host.
        None if url.starts_with("ws://") || url.starts_with("wss://") => {}
        _ => {
            return blocked("websocket connector_config.url scheme must be ws or wss".to_owned());
        }
    }
    let host = parsed
        .as_ref()
        .and_then(Url::host_str)
        .filter(|host| !host.is_empty());
    host.map_or_else(
        || blocked("websocket connector_config.url must include a host".to_owned()),
        |host| Ok(host.to_owned()),
    )
}
