// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `host:port` of a stored graphical target.
//!
//! The registry stores an IPv6 address without its brackets, `::1:5900`, as
//! the reference does; read by the rules for an endpoint that has no host. The
//! last colon always starts the port there, so nothing is lost.

use crate::graphical::Definition;

/// Host and port of an endpoint the registry has normalised. The host has no
/// brackets.
pub(super) fn split(endpoint: &str) -> Option<(&str, u16)> {
    let (host, port) = endpoint.rsplit_once(':')?;
    let host = host.strip_prefix('[').unwrap_or(host);
    let host = host.strip_suffix(']').unwrap_or(host);
    let port = port.parse().ok().filter(|port| *port != 0)?;
    (!host.is_empty()).then_some((host, port))
}

/// The endpoint as a client could send it back: an IPv6 address in brackets.
pub(super) fn bracketed(endpoint: &str) -> String {
    match split(endpoint) {
        Some((host, port)) if host.contains(':') => format!("[{host}]:{port}"),
        _ => endpoint.to_owned(),
    }
}

/// Where a target is.
pub(super) fn of(target: &Definition) -> Option<(&str, u16)> {
    split(target.endpoint.as_deref()?)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{bracketed, split};
    use crate::graphical::{parse_litevirt_endpoint, parse_rfb_endpoint};

    #[test]
    fn stored_endpoints_split() {
        assert_eq!(split("vm.example:5900"), Some(("vm.example", 5900)));
        assert_eq!(split("2001:db8::1:5900"), Some(("2001:db8::1", 5900)));
        assert_eq!(split("[2001:db8::1]:5900"), Some(("2001:db8::1", 5900)));
        for bad in ["", "vm", ":5900", "vm:", "vm:0", "vm:70000", "[]:1"] {
            assert_eq!(split(bad), None, "{bad}");
        }
    }

    proptest! {
        #[test]
        fn a_normalised_endpoint_is_read_back(ip: std::net::Ipv6Addr, port in 1u16..) {
            let sent = format!("[{ip}]:{port}");
            let (host, port) = parse_rfb_endpoint(Some(&sent)).unwrap();
            let stored = format!("{host}:{port}");
            prop_assert_eq!(split(&stored), Some((host.as_str(), port)));
            let shown = bracketed(&stored);
            prop_assert_eq!(&bracketed(&shown), &shown);
            prop_assert_eq!(parse_rfb_endpoint(Some(&shown)).unwrap(), (host.clone(), port));
            prop_assert_eq!(parse_litevirt_endpoint(Some(&shown)).unwrap(), (host, port));
        }

        #[test]
        fn nothing_panics(text in ".*") {
            let _ = split(&bracketed(&text));
        }
    }
}
