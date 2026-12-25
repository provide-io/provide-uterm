// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of what a webhook delivery connects to.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::HeaderMap;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use url::Host;

use super::webhook_guard::WebhookGuard;
use crate::serverauth::tests::asked_of;
use crate::serverauth::{post_along, Egress, Resolver, Route};

struct Recorded(Vec<IpAddr>);

#[async_trait]
impl Resolver for Recorded {
    async fn resolve(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        Ok(self.0.clone())
    }
}

fn addresses(list: &Value) -> Vec<IpAddr> {
    let list = list.as_array().unwrap().iter();
    list.map(|ip| ip.as_str().unwrap().parse().unwrap())
        .collect()
}

/// Delivers along `route` as if this machine had its addresses: what cannot be
/// reached is `::1`, where nothing listens. Returns what was asked for.
async fn deliver(route: &Route, unreachable: &[IpAddr], tls: bool) -> (String, u16) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut here = route.clone();
    here.url.set_port(Some(port)).unwrap();
    here.url
        .set_scheme(if tls { "https" } else { "http" })
        .unwrap();
    for address in &mut here.addresses {
        *address = if unreachable.contains(address) {
            Ipv6Addr::LOCALHOST.into()
        } else {
            Ipv4Addr::LOCALHOST.into()
        };
    }
    let limit = Duration::from_secs(5);
    let sending = post_along(&here, limit, HeaderMap::new(), b"{}".to_vec());
    tokio::select! {
        asked = asked_of(&listener, tls) => (asked, port),
        sent = sending => panic!("nothing was asked: {sent:?}"),
    }
}

#[tokio::test]
async fn deliveries_go_to_the_addresses_that_were_checked() {
    let corpus: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_connectors_golden.json"
    )))
    .unwrap();
    let cases = corpus["webhook_delivery"].as_array().unwrap();
    assert_eq!(cases.len(), 9);
    for case in cases {
        let name = &case["name"];
        let guard = WebhookGuard {
            egress: Egress::direct(Arc::new(Recorded(addresses(&case["resolved"])))),
            allow_loopback: false,
        };
        let checked = guard.check(case["url"].as_str().unwrap()).await;
        let expected = case["dials"].as_array().unwrap();
        assert_eq!(checked.is_err(), expected.is_empty(), "{name}");
        let Ok(destination) = checked else { continue };

        let unreachable = addresses(&case["unreachable"]);
        let url = &destination.url;
        let host = url.host_str().unwrap();
        let shown = url
            .port()
            .map_or(host.to_owned(), |port| format!("{host}:{port}"));
        let secure = url.scheme() == "https";
        let mut dials = Vec::new();
        for address in &destination.addresses {
            dials.push(json!({
                "address": address.to_string(),
                "host_header": shown,
                "port": url.port_or_known_default(),
                "server_name": secure.then_some(host),
            }));
            if !unreachable.contains(address) {
                break;
            }
        }
        assert_eq!(&dials, expected, "{name}");
        // An address in the URL is where the client goes without asking.
        if matches!(url.host(), Some(Host::Domain(_))) {
            let (asked, port) = deliver(&destination, &unreachable, false).await;
            assert_eq!(asked, format!("{host}:{port}"), "{name}");
            let (asked, _) = deliver(&destination, &unreachable, true).await;
            assert_eq!(asked, host, "{name}");
        }
    }
}
