// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which addresses a session webhook may be delivered to (Go
//! `server_egress_webhook_test.go`; the cases of `conformance/EGRESS_GUARD.md`
//! section 6).

#![cfg(test)]

mod server_admin_kit;
mod server_support;

use std::sync::Arc;

use provide_uterm::server::{
    ServerCore, WebhookManager as _, WebhookOptions, WebhookRegistry, WebhookRejected,
    WebhookRequest,
};
use provide_uterm::serverauth::Egress;
use provide_uterm::serverconfig::Secret;
use provide_uterm::tunnel::MemStore;
use serde_json::Value;
use server_admin_kit::Names;
use server_support::{config, golden};

/// Whether a server with this configuration takes a webhook to `url`.
fn guard(host: &str, allow: bool, names: &Arc<Names>) -> WebhookRegistry {
    let mut config = config();
    host.clone_into(&mut config.server.host);
    config.webhooks.allow_loopback_destinations = allow;
    let clock = provide_uterm::hub::new_real_clock();
    let core = ServerCore::new(&config, clock, |_| {}).unwrap();
    let options = WebhookOptions {
        egress: Egress::direct(names.clone()),
        ..WebhookOptions::for_server(&config, &core, Arc::new(MemStore::new()))
    };
    WebhookRegistry::new(core.hub, options)
}

/// Section 6 of the contract, up to its delivery rows.
#[tokio::test]
async fn the_egress_contract() {
    let names = Names::of(&[
        ("private.example", &["10.1.2.3"]),
        ("mixed.example", &["93.184.216.34", "169.254.169.254"]),
        (
            "public.example",
            &["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"],
        ),
        ("empty.example", &[]),
        ("local.example", &["127.0.0.1"]),
        // What the guard must refuse by name alone.
        ("metadata.google.internal", &["93.184.216.34"]),
    ]);
    let refused = Some("webhook url host is not allowed");
    let unresolved = Some("webhook url host could not be resolved");
    // The bind address, the key, and what becomes of loopback.
    for (host, allow, loopback) in [
        ("127.0.0.1", false, None),
        ("localhost", false, None),
        ("0.0.0.0", false, refused),
        ("0.0.0.0", true, None),
        ("127.0.0.1", true, None),
    ] {
        let webhooks = guard(host, allow, &names);
        for (url, expected) in [
            ("http://127.0.0.1:9/", loopback),
            ("http://127.8.8.8/", loopback),
            ("http://[::1]/", loopback),
            ("http://[::ffff:127.0.0.1]/", loopback),
            ("http://localhost/", loopback),
            ("http://LOCALHOST./", loopback),
            ("http://a.localhost/", loopback),
            ("http://local.example/", loopback),
            // The parser reads these as 127.0.0.1, and so does the client.
            ("http://127.1/", loopback),
            ("http://2130706433/", loopback),
            ("http://0x7f.0.0.1/", loopback),
            ("http://169.254.169.254/latest/meta-data/", refused),
            ("http://100.100.100.200/", refused),
            ("http://[fd00:ec2::254]/", refused),
            (
                "http://[fd00:ec2::254%251]/",
                Some("webhook url is invalid"),
            ),
            ("http://[64:ff9b::169.254.169.254]/", refused),
            ("http://[64:ff9b::127.0.0.1]/", refused),
            ("http://[2002:7f00:1::]/", refused),
            ("http://[::ffff:10.0.0.1]/", refused),
            ("http://10.0.0.1/", refused),
            ("http://192.168.1.1/", refused),
            ("http://172.16.0.1/", refused),
            ("http://100.64.0.1/", refused),
            ("http://169.254.1.1/", refused),
            ("http://[fe80::1]/", refused),
            ("http://0.0.0.0/", refused),
            ("http://224.0.0.1/", refused),
            ("http://255.255.255.255/", refused),
            ("http://metadata.google.internal/", refused),
            ("http://Metadata.Google.Internal./", refused),
            ("http://private.example/", refused),
            ("http://mixed.example/", refused),
            ("http://empty.example/", unresolved),
            ("http://unknown.example/", unresolved),
            ("https://public.example/hook", None),
            ("https://93.184.216.34/hook", None),
        ] {
            let verdict = webhooks.validate_url(url).await.err();
            let expected = expected.map(|text| WebhookRejected::Invalid(text.to_owned()));
            assert_eq!(verdict, expected, "{url} on {host}, {allow}");
        }
        // Registering checks again: it is not only the routes that call it.
        let request = WebhookRequest {
            session_id: "demo".to_owned(),
            url: "http://10.0.0.1/".to_owned(),
            secret: Some(Secret::new("s")),
            ..WebhookRequest::default()
        };
        assert!(webhooks.register(request).await.is_err());
    }
}

/// Go `TestEgressIPClassificationParity` over the literals both ports share.
/// Loopback is internal there and has a rule of its own here, which is closed.
#[tokio::test]
async fn literal_addresses_golden() {
    let webhooks = guard("0.0.0.0", false, &Names::of(&[]));
    let go = format!(
        "{}/../provide-uterm-go/server/testdata/egress_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let go: Value = serde_json::from_str(&std::fs::read_to_string(go).unwrap()).unwrap();
    let mut verdicts: Vec<(String, bool)> = Vec::new();
    for case in go["ips"].as_array().unwrap() {
        let ip = case["ip"].as_str().unwrap().to_owned();
        verdicts.push((ip, case["blocked_private"].as_bool().unwrap()));
    }
    for case in golden("egress")["literals"].as_array().unwrap() {
        let ip = case["input"].as_str().unwrap().to_owned();
        verdicts.push((ip, !case["strict"].is_null()));
    }
    let mut checked = 0;
    for (ip, blocked) in &verdicts {
        let Ok(address) = ip.parse::<std::net::IpAddr>() else {
            continue;
        };
        let url = match address {
            std::net::IpAddr::V4(ip) => format!("http://{ip}/"),
            std::net::IpAddr::V6(ip) => format!("http://[{ip}]/"),
        };
        let refused = webhooks.validate_url(&url).await.is_err();
        assert_eq!(refused, *blocked, "{ip}");
        checked += 1;
    }
    assert_eq!((verdicts.len(), checked), (85, 83));
}
