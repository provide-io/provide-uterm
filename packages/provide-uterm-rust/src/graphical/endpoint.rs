// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Endpoint parsing.
//!
//! Hosts and brackets are read by the rules of `CPython`'s `urlsplit`, which
//! the C# port reproduces and the shared corpus records.

use std::net::Ipv6Addr;

use super::GraphicalError;

/// Longest endpoint accepted, in bytes.
const MAX_ENDPOINT_BYTES: usize = 2048;

const BAD_RFB: GraphicalError =
    GraphicalError::invalid("invalid endpoint; expected host:port or rfb://host:port");
const BAD_LITEVIRT: GraphicalError =
    GraphicalError::invalid("invalid endpoint; expected host:port");
const BAD_PORT: GraphicalError = GraphicalError::invalid("invalid endpoint port");

/// Parses `host:port`, `rfb://host:port`, or either after `dns:///`.
///
/// # Errors
///
/// When the endpoint is absent, has no host, or its port is not `1..=65535`.
pub fn parse_rfb_endpoint(raw: Option<&str>) -> Result<(String, u16), GraphicalError> {
    let raw = required(raw, "endpoint is required for protocol rfb")?;
    if raw.len() > MAX_ENDPOINT_BYTES {
        return Err(BAD_RFB);
    }
    let endpoint = strip_prefix_ignore_case(raw, "dns:///")
        .unwrap_or(raw)
        .trim();
    let rest = match strip_prefix_ignore_case(endpoint, "rfb://") {
        Some(rest) => rest,
        None if endpoint.contains(':') => endpoint,
        None => return Err(BAD_RFB),
    };
    host_and_port(rest, &BAD_RFB)
}

/// Parses a litevirt gRPC target: `host:port`, optionally after `dns:///`. It
/// takes no scheme.
///
/// # Errors
///
/// When the endpoint is absent, has no host, or its port is not `1..=65535`.
pub fn parse_litevirt_endpoint(raw: Option<&str>) -> Result<(String, u16), GraphicalError> {
    let raw = required(raw, "endpoint is required for protocol litevirt")?;
    if raw.len() > MAX_ENDPOINT_BYTES {
        return Err(BAD_LITEVIRT);
    }
    let endpoint = strip_prefix_ignore_case(raw, "dns:///").unwrap_or(raw);
    host_and_port(endpoint, &BAD_LITEVIRT)
}

fn required<'a>(raw: Option<&'a str>, message: &'static str) -> Result<&'a str, GraphicalError> {
    raw.map(str::trim)
        .filter(|raw| !raw.is_empty())
        .ok_or(GraphicalError::invalid(message))
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = text.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// Reads the network location that `rest`, a URL after its `scheme://`, starts
/// with.
fn host_and_port(rest: &str, bad_host: &GraphicalError) -> Result<(String, u16), GraphicalError> {
    let cleaned = rest.replace(['\t', '\r', '\n'], "");
    let netloc = cleaned.split(['/', '?', '#']).next().unwrap_or_default();
    if !brackets_are_valid(netloc) {
        return Err(bad_host.clone());
    }
    let info = after_credentials(netloc);
    let (host, port) = match info.split_once('[') {
        Some((_, bracketed)) => {
            let (host, after) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            (host, after.split_once(':').map_or("", |(_, port)| port))
        }
        None => info.split_once(':').unwrap_or((info, "")),
    };
    if host.is_empty() {
        return Err(bad_host.clone());
    }
    // A zone identifier names an interface, whose case matters.
    let host = match host.split_once('%') {
        Some((address, zone)) => format!("{}%{zone}", address.to_lowercase()),
        None => host.to_lowercase(),
    };
    Ok((host, parse_port(port)?))
}

fn after_credentials(netloc: &str) -> &str {
    netloc.rsplit_once('@').map_or(netloc, |(_, info)| info)
}

fn parse_port(text: &str) -> Result<u16, GraphicalError> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(BAD_PORT);
    }
    text.parse().ok().filter(|port| *port != 0).ok_or(BAD_PORT)
}

/// `urlsplit`'s bracket rules: they come in order, nothing sits either side of
/// them, and what is between them is an address rather than a name.
fn brackets_are_valid(netloc: &str) -> bool {
    match (netloc.contains('['), netloc.contains(']')) {
        (false, false) => return true,
        (true, true) => {}
        _ => return false,
    }
    let info = after_credentials(netloc);
    let Some((before, bracketed)) = info.split_once('[') else {
        // The brackets are in the credentials.
        let host = info.split(':').next().unwrap_or_default();
        return is_bracketed_host(host);
    };
    if !before.is_empty() {
        return false;
    }
    match bracketed.split_once(']') {
        Some((host, after)) => {
            (after.is_empty() || after.starts_with(':')) && is_bracketed_host(host)
        }
        None => is_bracketed_host(bracketed),
    }
}

/// An IPv6 address, with or without a zone, or an `IPvFuture` one.
fn is_bracketed_host(host: &str) -> bool {
    if let Some(future) = host.strip_prefix('v') {
        return future.split_once('.').is_some_and(|(version, address)| {
            !version.is_empty()
                && version.bytes().all(|byte| byte.is_ascii_hexdigit())
                && !address.is_empty()
        });
    }
    let address = match host.split_once('%') {
        Some((_, zone)) if zone.is_empty() || zone.contains('%') => return false,
        Some((address, _)) => address,
        None => host,
    };
    address.parse::<Ipv6Addr>().is_ok()
}
