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

use super::webhook_delivery::{Address, Outcome};
use super::webhook_guard::WebhookGuard;
use super::{WebhookOptions, WebhookRegistry};
use crate::server::{ServerCore, WebhookManager as _};
use crate::serverauth::tests::asked_of;
use crate::serverauth::tests::proxy::replay;
use crate::serverauth::{post_along, Egress, Resolver, Route};
use crate::serverconfig::UtermServerConfig;

/// These addresses for any name; without them it never answers.
struct Recorded(Option<Vec<IpAddr>>);

#[async_trait]
impl Resolver for Recorded {
    async fn resolve(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        match &self.0 {
            Some(addresses) => Ok(addresses.clone()),
            None => std::future::pending().await,
        }
    }
}

fn addresses(list: &Value) -> Option<Vec<IpAddr>> {
    let list = list.as_array()?.iter();
    let read = list.map(|ip| ip.as_str().unwrap().parse().unwrap());
    Some(read.collect())
}

fn corpus() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_connectors_golden.json"
    )))
    .unwrap()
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
    for address in &mut here.way.addresses {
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

/// The time that passes in `work`, in seconds.
async fn taken(work: impl std::future::Future) -> Value {
    let started = tokio::time::Instant::now();
    work.await;
    json!(started.elapsed().as_secs_f64().round())
}

/// Time is paused, so what passes is what the code itself waits for.
#[tokio::test(start_paused = true)]
async fn a_resolver_that_never_answers_is_given_up_on() {
    let corpus = corpus();
    let limits = &corpus["webhook_dns_timeouts"];
    assert_eq!(limits.as_object().unwrap().len(), 3);
    let url = "https://hook.example/in";
    let clock = crate::hub::new_real_clock();
    let core = ServerCore::new(&UtermServerConfig::default(), clock, |_| {}).unwrap();
    let options = WebhookOptions {
        egress: Egress::direct(Arc::new(Recorded(None))),
        ..WebhookOptions::default()
    };
    let egress = options.egress.clone();
    let webhooks = WebhookRegistry::new(core.hub, options);
    let registering = async { assert!(webhooks.validate_url(url).await.is_err()) };
    assert_eq!(taken(registering).await, limits["registration_s"]);

    let courier = webhooks.courier();
    let address = Address {
        webhook_id: "w".to_owned(),
        session_id: "s".to_owned(),
        url: url.to_owned(),
        secret: None,
    };
    let delivering = async {
        let outcome = courier.deliver(&address, serde_json::Map::new()).await;
        assert!(matches!(outcome, Outcome::Refused));
    };
    assert_eq!(taken(delivering).await, limits["delivery_s"]);

    let asking = async { assert!(egress.operator_route(url).await.is_err()) };
    assert_eq!(taken(asking).await, limits["operator_guard_s"]);
}

#[tokio::test]
async fn deliveries_go_to_the_addresses_that_were_checked() {
    let corpus = corpus();
    let cases = corpus["webhook_delivery"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    for case in cases {
        let name = &case["name"];
        let guard = WebhookGuard {
            egress: Egress::direct(Arc::new(Recorded(addresses(&case["resolved"])))),
            allow_loopback: false,
        };
        let checked = guard
            .route(case["url"].as_str().unwrap(), Duration::from_secs(5))
            .await;
        let expected = case["dials"].as_array().unwrap();
        assert_eq!(checked.is_err(), expected.is_empty(), "{name}");
        let Ok(destination) = checked else { continue };

        let unreachable = addresses(&case["unreachable"]).unwrap();
        let url = &destination.url;
        let host = url.host_str().unwrap();
        let shown = url
            .port()
            .map_or(host.to_owned(), |port| format!("{host}:{port}"));
        let secure = url.scheme() == "https";
        let mut dials = Vec::new();
        for address in &destination.way.addresses {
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

#[tokio::test]
async fn a_delivery_takes_the_recorded_way() {
    replay("session", 108, async |target, egress, allow_loopback| {
        let guard = WebhookGuard {
            egress,
            allow_loopback,
        };
        let limit = Duration::from_secs(5);
        let checked = guard.check(target, limit).await;
        let route = guard.route(target, limit).await;
        assert_eq!(checked, route.as_ref().map(drop).map_err(|error| *error));
        route.ok()
    })
    .await;
}
