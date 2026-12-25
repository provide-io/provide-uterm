// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which way a webhook request leaves.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::ConnectInfo;
use axum::http::HeaderMap;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::super::egress::is_metadata_address;
use super::super::jwks::JwksClient;
use super::super::outbound::{bearer_headers, HttpClient};
use super::super::*;
use super::security::section;
use super::{asked_of, clock, loopback, serve, signed, KEY};
use crate::fanout::FanOutPolicyGate as _;
use crate::hub::{
    BehavioralAuditGate as _, BehavioralThresholds, ConnectionHeuristics, PolicyContext,
    PolicyGate as _, TelemetryEvent, TelemetrySink as _,
};
use crate::serverconfig::Secret;

/// Every kind of operator webhook in this module.
pub(super) const KINDS: [&str; 7] = [
    "authorization",
    "behavioral_audit",
    "fanout_policy",
    "identity_provider",
    "input_policy",
    "jwks",
    "telemetry",
];

/// Has the webhook of `kind` at `url` asked its question, once.
pub(super) async fn ask(kind: &str, url: &str, egress: Egress) {
    let secret = Some(Secret::from(KEY));
    let context = PolicyContext::default();
    let policy = {
        let egress = egress.clone();
        || WebhookPolicyGate::new(url, secret.clone(), 5.0, egress, clock())
    };
    match kind {
        "authorization" => {
            let options = WebhookAuthzOptions {
                secret,
                ..WebhookAuthzOptions::new(url)
            };
            let provider = WebhookAuthorizationProvider::new(options, egress, clock());
            let alice = Principal::new("alice", [Role::Viewer]);
            provider.is_admin(&alice).await;
        }
        "behavioral_audit" => {
            let gate = WebhookBehavioralAuditGate::new(url, secret, false, egress, clock());
            let typed = ConnectionHeuristics {
                cps: 1.0,
                jitter: 0.0,
                timestamp: 0.0,
            };
            let limits = BehavioralThresholds::default();
            let _ = gate.audit_connection(typed, &context, limits).await;
        }
        "fanout_policy" => {
            let _ = policy().intercept_fanout("ls", &context, "g").await;
        }
        "identity_provider" => {
            let options = WebhookIdpOptions {
                secret,
                ..WebhookIdpOptions::new(url)
            };
            let provider = WebhookIdentityProvider::new(options, egress, clock(), None);
            let _ = provider.authenticate(&AuthRequest::default()).await;
        }
        "input_policy" => {
            let _ = policy().intercept_input("ls", &context).await;
        }
        "jwks" => {
            let keys = JwksClient::new(url.to_owned(), egress, clock());
            assert!(keys.key(Some("k1")).await.is_err());
        }
        "telemetry" => {
            let sink = WebhookTelemetrySink::new(url, secret, 5.0, egress, clock());
            let event = TelemetryEvent {
                event_type: "e".to_owned(),
                worker_id: "w".to_owned(),
                principal: None,
                role: None,
                metadata: serde_json::Map::new(),
                timestamp: 0.0,
            };
            sink.emit(event).await.unwrap();
            sink.drain(Duration::from_secs(10)).await;
        }
        other => panic!("no webhook {other}"),
    }
}

/// Finds the same addresses every time, and counts how often it is asked.
struct Recorded {
    addresses: Vec<IpAddr>,
    asked: AtomicUsize,
}

impl Recorded {
    fn new(addresses: Vec<IpAddr>) -> Arc<Self> {
        let asked = AtomicUsize::new(0);
        Arc::new(Self { addresses, asked })
    }
}

#[async_trait]
impl Resolver for Recorded {
    async fn resolve(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(self.addresses.clone())
    }
}

fn addresses(list: &Value) -> Vec<IpAddr> {
    let list = list.as_array().unwrap().iter();
    list.map(|ip| ip.as_str().unwrap().parse().unwrap())
        .collect()
}

/// The kinds that are asked from elsewhere are held to the same rows in
/// `tests/server_operator_webhooks.rs`. No webhook here answers `output_policy`.
const KINDS_ELSEWHERE: [&str; 5] = [
    "discovery",
    "output_policy",
    "pam_owner",
    "recording",
    "spawn_policy",
];

#[tokio::test]
async fn operator_webhooks_go_to_the_addresses_that_were_checked() {
    for row in section("security_connectors_golden.json", "operator_webhooks", 5) {
        let name = &row["name"];
        let kinds = row["kinds"].as_array().unwrap().iter();
        let kinds = kinds.map(|kind| kind.as_str().unwrap());
        let kinds: Vec<&str> = kinds.filter(|k| !KINDS_ELSEWHERE.contains(k)).collect();
        assert_eq!(kinds, KINDS);

        let (resolved, unreachable) = (addresses(&row["resolved"]), addresses(&row["unreachable"]));
        let egress = Egress::direct(Recorded::new(resolved.clone()));
        let route = egress.operator_route(row["url"].as_str().unwrap()).await;
        let mut dials = Vec::new();
        for address in route.iter().flat_map(|route| &route.way.addresses) {
            let url = &route.as_ref().unwrap().url;
            let host = url.host_str().unwrap();
            let shown = url.port().map(|port| format!("{host}:{port}"));
            dials.push(json!({
                "address": address.to_string(),
                "host_header": shown.unwrap_or(host.to_owned()),
                "port": url.port_or_known_default(),
                "server_name": host,
            }));
            if !unreachable.contains(address) {
                break;
            }
        }
        assert_eq!(json!(dials), row["dials"], "{name}");

        // As if this machine had the addresses. Nothing listens on `::1`.
        let here = resolved.iter().map(|address| {
            if unreachable.contains(address) {
                Ipv6Addr::LOCALHOST.into()
            } else if is_metadata_address(*address) {
                *address
            } else {
                Ipv4Addr::LOCALHOST.into()
            }
        });
        let here: Vec<IpAddr> = here.collect();
        for kind in KINDS {
            for tls in [false, true] {
                let resolver = Recorded::new(here.clone());
                let egress = Egress::direct(Arc::<Recorded>::clone(&resolver));
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
                let port = listener.local_addr().unwrap().port();
                let scheme = if tls { "https" } else { "http" };
                let url = format!("{scheme}://ops.example:{port}/in");
                let asked = tokio::select! {
                    biased;
                    asked = asked_of(&listener, tls) => Some(asked),
                    () = ask(kind, &url, egress) => None,
                };
                let host = if tls {
                    "ops.example".to_owned()
                } else {
                    format!("ops.example:{port}")
                };
                let expected = (!dials.is_empty()).then_some(host);
                assert_eq!(asked, expected, "{kind}: {name}");
                assert_eq!(resolver.asked.load(Ordering::SeqCst), 1, "{kind}: {name}");
            }
        }
    }
}

/// A connection is kept for as long as the requests go the same way.
#[tokio::test]
async fn a_connection_is_used_again_on_the_same_way() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let callers = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&callers);
    let answer = move |ConnectInfo(caller): ConnectInfo<SocketAddr>| {
        seen.lock().unwrap().push(caller);
        std::future::ready("{}")
    };
    let app = axum::Router::new().fallback(answer);
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = HttpClient::new(Duration::from_secs(5), loopback());
    let same = format!("http://ops.example:{port}/in");
    for _ in 0..3 {
        client.get(&same, HeaderMap::new()).await.unwrap();
    }
    let elsewhere = format!("http://localhost:{port}/in");
    client.get(&elsewhere, HeaderMap::new()).await.unwrap();
    let callers = callers.lock().unwrap();
    assert!(callers[0] == callers[1] && callers[1] == callers[2]);
    assert_ne!(callers[2], callers[3]);
}

#[test]
fn a_bearer_token_is_sent_if_there_is_one() {
    let headers = |token: Option<&str>| bearer_headers(token.map(Secret::from).as_ref());
    assert!(headers(None).unwrap().is_empty());
    assert!(headers(Some("")).unwrap().is_empty());
    let sent = headers(Some("t-1")).unwrap();
    assert_eq!(sent["authorization"], "Bearer t-1");
    assert!(sent["authorization"].is_sensitive());
    assert!(headers(Some("t\n1")).is_err());
}

/// The variables that name a proxy, in both of the ways they are written.
const PROXY_VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
];

/// Set in the process that has the variables.
const INSIDE: &str = "UTERM_TEST_AMBIENT_PROXY";

/// A process reads its environment when it likes, so this one runs the test
/// again in another that starts with a proxy in it.
#[tokio::test]
async fn no_proxy_from_the_environment_is_asked() {
    if std::env::var_os(INSIDE).is_some() {
        for kind in KINDS.into_iter().chain(["a session's own"]) {
            let asked = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&asked);
            let url = serve(move |_, _| {
                count.fetch_add(1, Ordering::SeqCst);
                signed(&json!({"allow": true}))
            })
            .await;
            if kind == "a session's own" {
                let (limit, url) = (Duration::from_secs(5), url.parse::<url::Url>().unwrap());
                let route = loopback()
                    .route(url.as_str(), url.clone(), limit, |_| true)
                    .await
                    .unwrap();
                let sent = post_along(&route, limit, HeaderMap::new(), Vec::new());
                assert_eq!(sent.await.unwrap(), 200);
            } else {
                ask(kind, &url, loopback()).await;
            }
            assert_eq!(asked.load(Ordering::SeqCst), 1, "{kind}");
        }
        return;
    }
    let hostile = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy = format!("http://{}", hostile.local_addr().unwrap());
    let test = concat!(module_path!(), "::no_proxy_from_the_environment_is_asked");
    let (_, test) = test.split_once("::").unwrap();
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test])
        .env(INSIDE, "1")
        .kill_on_drop(true);
    for variable in PROXY_VARIABLES {
        command.env(variable, &proxy);
    }
    tokio::select! {
        ran = command.output() => {
            let ran = ran.unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(ran.status.success() && said.contains("1 passed"), "{said}");
        }
        _ = hostile.accept() => panic!("the environment's proxy was asked"),
    }
}
