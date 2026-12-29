// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which hosts a model may not point a connector at.
//!
//! Port of `_is_internal_host` and `_numeric_ipv4`. Addresses are classified
//! by the tables of Python's `ipaddress`, names by a short denylist. Nothing
//! is resolved: what a public name points at is for the server's egress guard.

use std::net::{Ipv4Addr, Ipv6Addr};

use percent_encoding::percent_decode_str;
use reqwest::Url;

use crate::pycompat::strip;

const BLOCKED_NAMES: [&str; 3] = ["localhost", "metadata.google.internal", "metadata"];

type V4Net = (Ipv4Addr, u32);
type V6Net = (Ipv6Addr, u32);

const fn v4(a: u8, b: u8, c: u8, d: u8, prefix: u32) -> V4Net {
    (Ipv4Addr::new(a, b, c, d), prefix)
}

const fn v6(a: u16, b: u16, c: u16, last: u16, prefix: u32) -> V6Net {
    (Ipv6Addr::new(a, b, c, 0, 0, 0, 0, last), prefix)
}

/// `_IPv4Constants._private_networks`, which include class E, less loopback
/// and link-local.
const PRIVATE_V4: [V4Net; 10] = [
    v4(0, 0, 0, 0, 8),
    v4(10, 0, 0, 0, 8),
    v4(172, 16, 0, 0, 12),
    v4(192, 0, 0, 0, 24),
    v4(192, 0, 2, 0, 24),
    v4(192, 168, 0, 0, 16),
    v4(198, 18, 0, 0, 15),
    v4(198, 51, 100, 0, 24),
    v4(203, 0, 113, 0, 24),
    v4(240, 0, 0, 0, 4),
];
const PUBLIC_V4: [V4Net; 2] = [v4(192, 0, 0, 9, 32), v4(192, 0, 0, 10, 32)];

/// `_IPv6Constants._private_networks` less loopback and link-local.
const PRIVATE_V6: [V6Net; 5] = [
    v6(0x2001, 0, 0, 0, 23),
    v6(0x2001, 0xdb8, 0, 0, 32),
    v6(0x2002, 0, 0, 0, 16),
    v6(0x3fff, 0, 0, 0, 20),
    v6(0xfc00, 0, 0, 0, 7),
];
const PUBLIC_V6: [V6Net; 6] = [
    v6(0x2001, 1, 0, 1, 128),
    v6(0x2001, 1, 0, 2, 128),
    v6(0x2001, 3, 0, 0, 32),
    v6(0x2001, 4, 0x112, 0, 48),
    v6(0x2001, 0x20, 0, 0, 28),
    v6(0x2001, 0x30, 0, 0, 28),
];
/// `_IPv6Constants._reserved_networks`.
const RESERVED_V6: [V6Net; 15] = [
    v6(0, 0, 0, 0, 8),
    v6(0x100, 0, 0, 0, 8),
    v6(0x200, 0, 0, 0, 7),
    v6(0x400, 0, 0, 0, 6),
    v6(0x800, 0, 0, 0, 5),
    v6(0x1000, 0, 0, 0, 4),
    v6(0x4000, 0, 0, 0, 3),
    v6(0x6000, 0, 0, 0, 3),
    v6(0x8000, 0, 0, 0, 3),
    v6(0xa000, 0, 0, 0, 3),
    v6(0xc000, 0, 0, 0, 3),
    v6(0xe000, 0, 0, 0, 4),
    v6(0xf000, 0, 0, 0, 5),
    v6(0xf800, 0, 0, 0, 6),
    v6(0xfe00, 0, 0, 0, 9),
];

fn in_v4(ip: Ipv4Addr, nets: &[V4Net]) -> bool {
    nets.iter()
        .any(|(net, prefix)| (ip.to_bits() ^ net.to_bits()).leading_zeros() >= *prefix)
}

fn in_v6(ip: Ipv6Addr, nets: &[V6Net]) -> bool {
    nets.iter()
        .any(|(net, prefix)| (ip.to_bits() ^ net.to_bits()).leading_zeros() >= *prefix)
}

fn internal_v4(ip: Ipv4Addr, allow_private: bool) -> bool {
    ip.is_loopback()
        || ip.is_link_local()
        || (!allow_private && in_v4(ip, &PRIVATE_V4) && !in_v4(ip, &PUBLIC_V4))
}

fn internal_v6(ip: Ipv6Addr, allow_private: bool) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return internal_v4(mapped, allow_private);
    }
    let private = in_v6(ip, &PRIVATE_V6) && !in_v6(ip, &PUBLIC_V6);
    ip.is_loopback()
        || ip.is_unicast_link_local()
        || (!allow_private && (private || in_v6(ip, &RESERVED_V6)))
}

/// One part of a numeric address: decimal, `0x` hex or leading-zero octal.
fn inet_number(part: &str) -> Option<u32> {
    let (digits, radix) = if let Some(hex) = part.strip_prefix("0x").or(part.strip_prefix("0X")) {
        (hex, 16)
    } else if part.len() > 1 && part.starts_with('0') {
        (part, 8)
    } else {
        (part, 10)
    };
    // `from_str_radix` would take a sign.
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, radix).ok()
}

/// The C resolver's `inet_aton`, which takes the spellings Python's
/// `ipaddress` refuses: `2130706433`, `0x7f.1`, `0177.0.0.1`, `127.1`.
///
/// It stops at white space, as libc does. It never resolves a name.
#[must_use]
pub fn inet_aton(text: &str) -> Option<Ipv4Addr> {
    let numeric = text
        .split(|c: char| c.is_ascii_whitespace() || c == '\x0b')
        .next()?;
    let parts = numeric
        .split('.')
        .map(inet_number)
        .collect::<Option<Vec<u32>>>()?;
    let (last, leading) = parts.split_last()?;
    if leading.len() > 3 {
        return None;
    }
    let mut bits = 0_u32;
    let mut free = 32;
    for part in leading {
        free -= 8;
        bits |= u32::from(u8::try_from(*part).ok()?) << free;
    }
    let fits = free == 32 || *last < 1 << free;
    fits.then(|| Ipv4Addr::from_bits(bits | last))
}

/// Reports whether `host` is this machine, its network or a metadata service.
///
/// `allow_private` lets private and reserved ranges through; loopback and
/// link-local, where the metadata services live, stay refused.
#[must_use]
pub fn is_internal_host(host: &str, allow_private: bool) -> bool {
    let candidate = strip(host)
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_lowercase();
    if BLOCKED_NAMES.contains(&candidate.as_str()) || candidate.ends_with(".localhost") {
        return true;
    }
    // A zone picks an interface, not another address.
    let address = candidate.split('%').next().unwrap_or_default();
    if let Ok(ip) = address.parse::<Ipv6Addr>() {
        return internal_v6(ip, allow_private);
    }
    candidate
        .parse::<Ipv4Addr>()
        .ok()
        .or_else(|| inet_aton(&candidate))
        .is_some_and(|ip| internal_v4(ip, allow_private))
}

/// The internal host `url` names, if it does. `rest` is `url` after `://`.
///
/// The host is read as Python's `urlparse` reads it, and again as a browser
/// or `reqwest` would: a URL two parsers disagree about must pass both.
pub(super) fn internal_url_host(url: &str, rest: &str, allow_private: bool) -> Option<String> {
    let rest: String = rest
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let named = match host.split_once('[') {
        Some((_, bracketed)) => match bracketed.split_once(']') {
            Some((address, _)) => address,
            // Python cannot parse it, so nothing vouches for it.
            None => return Some(host.to_owned()),
        },
        None => host.split(':').next().unwrap_or_default(),
    }
    .to_lowercase();
    let decoded = percent_decode_str(&named).decode_utf8_lossy();
    if is_internal_host(&named, allow_private) || is_internal_host(&decoded, allow_private) {
        return Some(named);
    }
    Url::parse(url)
        .ok()?
        .host_str()
        .filter(|host| is_internal_host(host, allow_private))
        .map(str::to_owned)
}
