// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Webhooks behind `security.egress_proxy_url`. The rows for session webhooks
//! are replayed in `server/routes_admin/webhook_dials.rs`, with what is here.

use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::HeaderMap;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::super::egress::addresses_in_host;
use super::super::*;
use super::route::{ask, KINDS};
use super::security::section;
use super::{asked_on, clock, loopback, Fixed};
use crate::serverconfig::{self, EgressProxy, UtermServerConfig};
use crate::testlog::logged;

/// Finds what the corpus lists, and notes who was asked for.
pub(crate) struct Listed {
    names: Value,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Resolver for Listed {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        self.asked.lock().unwrap().push(host.to_owned());
        let found = self.names[host].as_array();
        let found = found.ok_or_else(|| io::Error::other("no such host"))?;
        let found = found.iter().map(|ip| ip.as_str().unwrap().parse().unwrap());
        Ok(found.collect())
    }
}

/// The head of the request that `stream` brings.
async fn head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    String::from_utf8(head).unwrap()
}

/// A proxy on this machine in place of the one a route names.
async fn proxy_here(credentials: &str) -> (TcpListener, EgressProxy) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("http://{credentials}proxy.example:{port}");
    (listener, EgressProxy::parse(&url).unwrap())
}

/// What a request along `route` first asks the proxy, and for an `https`
/// destination whom it asks for behind it.
async fn asked_of_proxy(mut route: Route) -> (String, Option<String>) {
    let (listener, here) = proxy_here("").await;
    route.way.addresses = vec![Ipv4Addr::LOCALHOST.into()];
    route.way.proxy = Some(here);
    // The client passes the brackets of an IPv6 address on to TLS, which finds
    // that no name (README.md), so there it ends with the CONNECT.
    let is_v6 = matches!(route.url.host(), Some(url::Host::Ipv6(_)));
    let is_tls = route.url.scheme() == "https" && !is_v6;
    let limit = Duration::from_secs(5);
    let sending = post_along(&route, limit, HeaderMap::new(), b"{}".to_vec());
    let hearing = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let head = head(&mut stream).await;
        let line = head.lines().next().unwrap().to_owned();
        if !is_tls {
            return (line, None);
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        (line, Some(asked_on(stream, true).await))
    };
    tokio::select! {
        heard = hearing => heard,
        sent = sending => panic!("the proxy was not asked: {sent:?}"),
    }
}

/// Holds the rows of one kind to what `decide` makes of them: the target, the
/// way out, and whether loopback is permitted.
pub(crate) async fn replay<F>(kind: &str, count: usize, decide: F)
where
    F: AsyncFn(&str, Egress, bool) -> Option<Route>,
{
    let rows = section("security_connectors_golden.json", "egress_proxy", 162);
    let corpus = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_connectors_golden.json"
    ));
    let corpus: Value = serde_json::from_str(corpus).unwrap();
    let names = &corpus["egress_proxy"]["resolver"];
    let rows = rows.iter().filter(|row| row["kind"] == kind);
    assert_eq!(rows.clone().count(), count);
    for row in rows {
        let resolver = Arc::new(Listed {
            names: names.clone(),
            asked: Mutex::default(),
        });
        let proxy = row["proxy"].as_str();
        let proxy = proxy.map(|url| EgressProxy::parse(url).unwrap());
        let egress = Egress::new(Arc::<Listed>::clone(&resolver), proxy.clone());
        let target = row["target"].as_str().unwrap();
        let permitted = row["loopback_permitted"].as_bool().unwrap();
        let mut got = row.clone();
        let fields = got.as_object_mut().unwrap();
        for name in ["outcome", "addresses", "authority", "request"] {
            fields.remove(name);
        }
        match decide(target, egress, permitted).await {
            None => got["outcome"] = json!("refused"),
            Some(route) if route.way.proxy.is_none() => {
                got["outcome"] = json!("direct");
                got["addresses"] = json!(route.way.addresses);
            }
            Some(route) => {
                assert_eq!(route.way.proxy, proxy);
                assert_eq!(json!(route.way.addresses), names["proxy.example"]);
                let host = route.url.host_str().unwrap().to_owned();
                let behind = match route.url.host() {
                    Some(url::Host::Domain(_)) => Some(host),
                    Some(url::Host::Ipv4(_)) => Some(String::new()),
                    _ => None,
                };
                let (line, name) = asked_of_proxy(route).await;
                let words: Vec<&str> = line.split(' ').collect();
                got["outcome"] = json!("proxy");
                if words[0] == "CONNECT" {
                    got["request"] = json!("CONNECT");
                    got["authority"] = json!(words[1]);
                    assert_eq!(name, behind, "{target}");
                } else {
                    assert_eq!(words[0], "POST");
                    got["request"] = json!("absolute-form");
                    got["authority"] = json!(words[1].split('/').nth(2));
                }
            }
        }
        let mut want = row.clone();
        for row in [&mut got, &mut want] {
            // An IPv6 address is written in more than one way.
            if let Some(address) = row["authority"]
                .as_str()
                .filter(|text| text.starts_with('['))
            {
                let url = url::Url::parse(&format!("http://{address}")).unwrap();
                row["authority"] = json!(url[url::Position::BeforeHost..url::Position::AfterPort]);
            }
        }
        assert_eq!(got, want);
        let asked = resolver.asked.lock().unwrap();
        assert!(proxy.is_none() || asked.iter().all(|name| name == "proxy.example"));
    }
}

#[tokio::test]
async fn an_operators_webhook_takes_the_recorded_way() {
    replay("operator", 54, async |target, egress, _| {
        egress.operator_route(target).await.ok()
    })
    .await;
}

fn behind(proxy: EgressProxy) -> Egress {
    let here = Fixed(Some(vec![Ipv4Addr::LOCALHOST.into()]));
    Egress::new(Arc::new(here), Some(proxy))
}

/// What is not on this machine has a name, as an address here is dialled.
const TARGET: &str = "http://ops.example/in";

#[tokio::test]
async fn every_webhook_goes_through_the_proxy() {
    logged("");
    for kind in KINDS {
        let (listener, proxy) = proxy_here("ops:hunt%40er2@").await;
        let hearing = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let head = head(&mut stream).await;
            let refusal = b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n";
            stream.write_all(refusal).await.unwrap();
            head
        };
        let (head, ()) = tokio::join!(hearing, ask(kind, TARGET, behind(proxy)));
        assert!(
            head.starts_with(&format!("POST {TARGET} HTTP/1.1\r\n")),
            "{kind}: {head}"
        );
        // `ops:hunt@er2`
        let sent = "proxy-authorization: Basic b3BzOmh1bnRAZXIy\r\n";
        assert!(head.contains(sent), "{kind}: {head}");
    }
    assert_eq!(logged("er2"), Vec::<String>::new());
}

#[tokio::test]
async fn the_credentials_are_for_the_proxy_only() {
    let (listener, proxy) = proxy_here("hunter2@").await;
    let egress = behind(proxy);
    let route = egress.operator_route("https://ops.example/in").await;
    let route = route.unwrap();
    let shown = format!("{egress:?} {route:?}");
    assert!(
        shown.contains("***@proxy.example") && !shown.contains("hunter2"),
        "{shown}"
    );
    let limit = Duration::from_secs(5);
    let sending = post_along(&route, limit, HeaderMap::new(), b"{}".to_vec());
    let hearing = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        head(&mut stream).await.to_lowercase()
    };
    let (sent, head) = tokio::join!(sending, hearing);
    // `hunter2:`
    assert!(
        head.contains("proxy-authorization: basic ahvudgvymjo=\r\n"),
        "{head}"
    );
    let error = sent.unwrap_err().to_string();
    assert!(
        !error.contains("hunter2") && !error.contains("aHVu"),
        "{error}"
    );
}

/// The proxy refuses connections, or its name leads nowhere or to a metadata
/// service. The destination would answer.
#[tokio::test]
async fn nothing_goes_past_a_proxy_that_cannot_be_used() {
    let destination = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = destination.local_addr().unwrap().port();
    let target = format!("http://ops.example:{port}/in");
    let (listener, proxy) = proxy_here("").await;
    drop(listener);
    let metadata = Fixed(Some(vec![
        Ipv4Addr::LOCALHOST.into(),
        "169.254.169.254".parse().unwrap(),
    ]));
    for egress in [
        behind(proxy.clone()),
        Egress::new(Arc::new(Fixed(None)), Some(proxy.clone())),
        Egress::new(Arc::new(metadata), Some(proxy)),
    ] {
        for kind in KINDS {
            tokio::select! {
                () = ask(kind, &target, egress.clone()) => {}
                _ = destination.accept() => panic!("{kind} went past the proxy"),
            }
        }
        let route = egress.operator_route(&target).await.unwrap();
        let sent = post_along(&route, Duration::from_secs(5), HeaderMap::new(), Vec::new());
        assert!(matches!(sent.await, Err(WebhookError::Http(_))));
    }
}

/// A name could mean an address to the proxy that it does not mean here.
#[test]
fn a_host_that_hides_an_address_is_refused() {
    for hidden in [
        "",
        ".",
        "a..b",
        "127.1",
        "0x7f.1",
        "0x",
        "0X7F.0.0.1",
        "010.0.0.1",
        "a.1",
        "1.",
        "metadata.google.internal",
        "METADATA.google.internal.",
        "1\u{66b}.example",
        "%31.example",
        "127.0.0.1..",
        "h\u{e9}.example",
        "a b",
        "::1%1",
        "256.0.0.1",
    ] {
        assert_eq!(addresses_in_host(hidden), None, "{hidden:?}");
    }
    let is = |host: &str, addresses: &[&str]| {
        let addresses = addresses.iter().map(|ip| ip.parse().unwrap()).collect();
        assert_eq!(addresses_in_host(host), Some(addresses), "{host}");
    };
    for name in [
        "hook.example",
        "HOOK.example.",
        "a_b-c",
        "1.example",
        "0x1g",
        "x.0y",
        "notlocalhost",
    ] {
        is(name, &[]);
    }
    for name in ["localhost", "LOCALHOST.", "a.localhost"] {
        is(name, &["127.0.0.1", "::1"]);
    }
    is("10.0.0.1.", &["10.0.0.1"]);
    is("::FFFF:10.0.0.1", &["::ffff:10.0.0.1"]);
}

/// The parser reads these hosts as others than are written, and the proxy might
/// be given either.
#[tokio::test]
async fn a_host_that_reads_two_ways_is_refused() {
    let (_, proxy) = proxy_here("").await;
    let egress = behind(proxy);
    for url in [
        "http://127.1/",
        "http://10.1/",
        "http://ex%61mple.com/",
        "http://ex\u{e4}mple.com/",
        "http://hook.exam\tple/",
        "http://1.2.3.4%2f.example/",
        "http://user@127.1/",
    ] {
        assert!(egress.operator_route(url).await.is_err(), "{url}");
    }
    for url in [
        "http://user:pass@hook.example:80/@x", // pragma: allowlist secret
        "http://hook.example\\@169.254.169.254/",
        "http://hook.example?@169.254.169.254/",
        "http://hook.example#x",
        "HTTP://HOOK.EXAMPLE",
    ] {
        let route = egress.operator_route(url).await.unwrap();
        assert_eq!(route.url.host_str(), Some("hook.example"), "{url}");
        assert!(route.way.proxy.is_some());
    }
    // Without a proxy nobody else reads the host.
    assert!(loopback().operator_route("http://10.1/").await.is_ok());
}

/// What a server builds from its configuration goes through the proxy of it.
#[tokio::test]
async fn the_configuration_names_the_proxy() {
    let (listener, proxy) = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        (listener, EgressProxy::parse(&url).unwrap())
    };
    let mut config = UtermServerConfig::default();
    config.security.egress_proxy_url = Some(proxy);
    config.auth.identity_provider = serverconfig::IdentityProvider::Webhook;
    config.auth.webhook_idp_url = Some("http://idp.invalid/".to_owned());
    config.governance.authz_webhook_url = Some("http://authz.invalid/".to_owned());
    let hearing = async |name: &str| {
        let (mut stream, _) = listener.accept().await.unwrap();
        let head = head(&mut stream).await;
        assert!(
            head.starts_with(&format!("POST http://{name}.invalid/")),
            "{head}"
        );
    };
    let identity = identity_provider_from_config(&config, None, clock(), None);
    let request = AuthRequest::default();
    let (_, ()) = tokio::join!(identity.authenticate(&request), hearing("idp"));
    let service = authorization_service_from_config(&config, clock());
    let alice = Principal::new("alice", [Role::Viewer]);
    let (_, ()) = tokio::join!(service.is_admin(&alice), hearing("authz"));
}
