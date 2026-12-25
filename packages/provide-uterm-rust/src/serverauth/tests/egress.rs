// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The egress guards beyond the recorded cases.

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use proptest::prelude::*;
use serde_json::json;

use super::super::egress::loggable_url;
use super::super::*;
use super::{clock, shared, Fixed};
use crate::serverconfig::ConnectorConfig;

fn settings(value: serde_json::Value) -> ConnectorConfig {
    ConnectorConfig(object(value).unwrap())
}

#[tokio::test]
async fn session_targets() {
    let resolver = Fixed(Some(vec!["10.0.0.1".parse().unwrap()]));
    let check = |kind: &'static str, value: serde_json::Value| {
        let resolver = &resolver;
        async move {
            let settings = settings(value);
            let checked = assert_session_egress_allowed(kind, &settings, true, resolver).await;
            checked.map_err(|error| error.to_string())
        }
    };
    let internal = |host: &str| {
        Err(format!(
            "connector target '{host}' resolves to a blocked internal address"
        ))
    };
    assert_eq!(check("ssh", json!({"host": "db"})).await, internal("db"));
    assert_eq!(check("telnet", json!({"host": 5})).await, internal("5"));
    assert_eq!(check("telnet", json!({})).await, Ok(()));
    assert_eq!(check("shell", json!({"host": "db"})).await, Ok(()));
    assert_eq!(
        check("ssh", json!({"host": null, "client_key_path": null})).await,
        Ok(())
    );
    let refused = |message: &str| Err(message.to_owned());
    assert_eq!(
        check("ssh", json!({"host": "8.8.8.8", "client_key_path": "/k"})).await,
        refused("ssh connector_config.client_key_path is not supported")
    );
    assert_eq!(
        check("websocket", json!({"url": "wss://db/x"})).await,
        internal("db")
    );
    assert_eq!(
        check("websocket", json!({"url": "ws://8.8.8.8:1/"})).await,
        Ok(())
    );
    let scheme = "websocket connector_config.url scheme must be ws or wss";
    for (url, message) in [
        (
            json!(null),
            "websocket connector requires connector_config.url",
        ),
        (json!("http://db/"), scheme),
        (json!("db"), scheme),
        (json!(5), scheme),
        (
            json!("ws://"),
            "websocket connector_config.url must include a host",
        ),
    ] {
        assert_eq!(
            check("websocket", json!({"url": url})).await,
            refused(message)
        );
    }
}

/// The spellings of an address that a client understands and a naive check
/// does not.
#[tokio::test]
async fn disguised_metadata_addresses() {
    let nowhere = Fixed(None);
    for url in [
        "http://2852039166/",
        "http://0xa9.0xfe.0xa9.0xfe/",
        "http://169.254.43518/",
        "http://x@169.254.169.254/",
    ] {
        assert!(
            assert_webhook_target_allowed(url, &super::nowhere())
                .await
                .is_err(),
            "{url}"
        );
    }
    // The zone names an interface, not another destination.
    let error = assert_ip_allowed("fd00:ec2::254%1", false).unwrap_err();
    assert_eq!(
        error.to_string(),
        "connector peer 'fd00:ec2::254%1' is a blocked metadata address"
    );
    assert!(
        assert_connector_target_allowed("fd00:ec2::254%1", false, &nowhere)
            .await
            .is_err()
    );
    let error = assert_ip_allowed("db", true).unwrap_err();
    assert_eq!(error, EgressError::NotAnAddress("db".to_owned()));
}

struct Counting(AtomicUsize);

#[async_trait]
impl Resolver for Counting {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        match host {
            "slow" => std::future::pending().await,
            "lost" => Err(io::Error::other("no such host")),
            _ => Ok(vec!["8.8.8.8".parse().unwrap()]),
        }
    }
}

#[tokio::test]
async fn names_are_remembered_for_a_minute() {
    let clock = clock();
    let inner = Arc::new(Counting(AtomicUsize::new(0)));
    let cache = CachingResolver::new(inner.clone(), shared(&clock));
    let calls = || inner.0.load(Ordering::SeqCst);
    clock.set_monotonic(0.0);
    for _ in 0..3 {
        assert_eq!(cache.resolve("one").await.unwrap().len(), 1);
    }
    assert_eq!(calls(), 1);
    clock.set_monotonic(EGRESS_DNS_TTL_S);
    cache.resolve("one").await.unwrap();
    assert_eq!(calls(), 2);
    for _ in 0..2 {
        assert!(cache.resolve("lost").await.is_err());
    }
    assert_eq!(calls(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_slow_resolver_is_given_up_on() {
    let resolver = Counting(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();
    assert!(assert_connector_target_allowed("slow", false, &resolver)
        .await
        .is_err());
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S)
    );
}

#[tokio::test]
async fn the_system_resolver_finds_loopback() {
    let found = SystemResolver.resolve("localhost").await.unwrap();
    assert!(!found.is_empty() && found.iter().all(IpAddr::is_loopback));
}

#[test]
fn logged_urls_hold_no_credentials() {
    for (url, logged) in [
        ("https://idp.example/hook", "https://idp.example/hook"),
        (
            "https://idp.example:8443/hook?key=s#f",
            "https://idp.example:8443/hook",
        ),
        ("https://u@idp.example/", "https://idp.example/"),
        ("nonsense?key=s", "<invalid URL>"),
    ] {
        assert_eq!(loggable_url(url), logged);
    }
}

/// Parts of a reserved IPv6 block are on the internet, and the rest is not.
#[test]
fn the_public_parts_of_a_reserved_block_are_reachable() {
    for (ip, internal) in [
        ("2001:1::1", false),
        ("2001:1::9", true),
        ("2001:db8::1", true),
        ("2606:4700::1111", false),
        ("::1", true),
        ("::", true),
    ] {
        assert_eq!(assert_ip_allowed(ip, true).is_err(), internal, "{ip}");
        assert!(assert_ip_allowed(ip, false).is_ok(), "{ip}");
    }
}

proptest! {
    #[test]
    fn every_wrapping_of_metadata_is_refused(high in any::<u16>(), rest in any::<u64>()) {
        let low = 0xa9fe_a9fe_u128;
        let wrapped = [
            low,
            (0xffff << 32) | low,
            (0x0064_ff9b_u128 << 96) | low,
            (0x2002_u128 << 112) | (low << 80) | (u128::from(high) << 64) | u128::from(rest),
        ];
        for bits in wrapped {
            let ip = std::net::Ipv6Addr::from(bits).to_string();
            prop_assert!(assert_ip_allowed(&ip, false).is_err(), "{}", ip);
        }
    }

    #[test]
    fn blocking_more_never_allows_more(bits in any::<u128>()) {
        let ip = std::net::Ipv6Addr::from(bits).to_string();
        prop_assert!(assert_ip_allowed(&ip, false).is_ok() || assert_ip_allowed(&ip, true).is_err());
    }
}
