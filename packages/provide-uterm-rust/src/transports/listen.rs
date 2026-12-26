// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a server listens.

use std::io;
use std::net::SocketAddr;

use tokio::net::{lookup_host, TcpListener};

/// Listens on `port` of `host`, an address, with or without its brackets, or a
/// name.
///
/// A name with several addresses is its IPv4 one. The reference listens on all
/// of them, and a server here has one. `localhost` is often `::1` first, and on
/// a machine that has no other IPv6 address no client is told of that one.
pub(crate) async fn listen(host: &str, port: u16) -> io::Result<TcpListener> {
    let host = host.trim().trim_matches(['[', ']']);
    let found = lookup_host((host, port)).await?;
    // The first of either kind. Never another one if that is taken: a client
    // would meet whoever has it.
    let address = found.min_by_key(SocketAddr::is_ipv6);
    let nowhere = || io::Error::new(io::ErrorKind::NotFound, "the name has no address");
    TcpListener::bind(address.ok_or_else(nowhere)?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn listening(host: &str) -> String {
        let listener = listen(host, 0).await.unwrap();
        listener.local_addr().unwrap().ip().to_string()
    }

    #[tokio::test]
    async fn an_address_is_itself_and_a_name_its_ipv4_one() {
        for (host, want) in [
            ("127.0.0.1", "127.0.0.1"),
            ("::1", "::1"),
            (" [::1] ", "::1"),
            ("::", "::"),
            ("localhost", "127.0.0.1"),
        ] {
            assert_eq!(listening(host).await, want, "{host}");
        }
    }

    #[tokio::test]
    async fn a_name_whose_address_is_taken_is_not_another_one() {
        let taken = listen("127.0.0.1", 0).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let refused = listen("localhost", port).await.unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AddrInUse);
    }
}
