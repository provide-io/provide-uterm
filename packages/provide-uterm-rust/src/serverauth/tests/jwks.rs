// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key set of an issuer: what is taken for one, and for how long.

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::IntoResponse as _;
use axum::Router;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;

use super::super::jwks::{JwksClient, COOLDOWN_S, FAILURE_BACKOFF_S, FETCH_TIMEOUT, LIFESPAN_S};
use super::super::outbound::HttpClient;
use super::super::*;
use super::security::document;
use super::{clock, found_at, loopback, plain, serve, shared};

#[tokio::test]
async fn only_a_plain_answer_of_the_issuer_holds_keys() {
    let section = &document("security_identity_golden.json")["jwks_fetch"];
    let limits = &section["limits"];
    assert_eq!(limits["fetch_s"], json!(FETCH_TIMEOUT.as_secs_f64()));
    assert_eq!(limits["lifespan_s"], json!(LIFESPAN_S));
    assert_eq!(limits["unknown_key_cooldown_s"], json!(COOLDOWN_S));
    assert_eq!(limits["failure_backoff_s"], json!(FAILURE_BACKOFF_S));
    let rows = section["cases"].as_array().unwrap();
    assert_eq!(rows.len(), 15);
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let status = StatusCode::from_u16(row["status"].as_u64().unwrap().try_into().unwrap());
        let headers: HeaderMap = row["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(header)
            .collect();
        let mut body = row["body"].as_str().unwrap().to_owned();
        let padding = row["padded_to"]
            .as_u64()
            .unwrap()
            .saturating_sub(body.len() as u64);
        body.push_str(&" ".repeat(padding.try_into().unwrap()));
        let answer = (status.unwrap(), headers, body);
        let app = Router::new().fallback(move |method: Method, uri: Uri| {
            let request = format!("{method} https://idp.example{uri}");
            seen.lock().unwrap().push(request);
            std::future::ready(answer.clone().into_response())
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!(
            "http://idp.example:{}/jwks",
            listener.local_addr().unwrap().port()
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let found = JwksClient::new(url, loopback(), clock())
            .key(Some("k1"))
            .await;
        assert_eq!(found.is_ok(), row["key"] == "k1", "{name}: {found:?}");
        assert_eq!(json!(*asked.lock().unwrap()), row["requests"], "{name}");
    }
}

fn header((name, value): (&String, &Value)) -> (HeaderName, HeaderValue) {
    let value = value.as_str().unwrap();
    (name.parse().unwrap(), value.parse().unwrap())
}

#[tokio::test]
async fn a_key_is_good_for_as_long_as_the_issuer_says() {
    let golden = document("security_identity_golden.json");
    let good = golden["jwks_fetch"]["cases"][0]["body"].as_str().unwrap();
    let key = serde_json::from_str::<Value>(good).unwrap()["keys"][0].take();
    let timelines = golden["jwks_cache"].as_array().unwrap();
    assert_eq!(timelines.len(), 6);
    for timeline in timelines {
        let published = Arc::new(Mutex::new(Value::Null));
        let fetches = Arc::new(AtomicUsize::new(0));
        let (served, count, key) = (published.clone(), fetches.clone(), key.clone());
        let url = serve(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            let Some(kids) = served.lock().unwrap().as_array().cloned() else {
                return plain(503, "");
            };
            let named = |kid| {
                let mut key = key.clone();
                key["kid"] = kid;
                key
            };
            let keys: Vec<Value> = kids.into_iter().map(named).collect();
            plain(200, &json!({"keys": keys}).to_string())
        })
        .await;
        let clock = clock();
        let client = JwksClient::new(url, loopback(), shared(&clock));
        for step in timeline["steps"].as_array().unwrap() {
            *published.lock().unwrap() = step["published"].clone();
            clock.set_monotonic(1000.0 + step["at"].as_f64().unwrap());
            let before = fetches.load(Ordering::SeqCst);
            let found = client.key(step["kid"].as_str()).await.is_ok();
            let fetched = fetches.load(Ordering::SeqCst) > before;
            let name = &timeline["name"];
            assert_eq!(json!(found), step["found"], "{name}: {step}");
            assert_eq!(json!(fetched), step["fetched"], "{name}: {step}");
        }
    }
}

/// A key set may be on the operator's own network, but not where a cloud keeps
/// its credentials.
#[tokio::test]
async fn a_metadata_service_publishes_no_keys() {
    let url = "http://idp.example/jwks".to_owned();
    let keys = JwksClient::new(url, found_at("169.254.169.254"), clock());
    let error = keys.key(Some("k1")).await.unwrap_err().to_string();
    assert!(error.contains("blocked metadata address"), "{error}");
}

/// Never answers.
struct Silent;

#[async_trait]
impl Resolver for Silent {
    async fn resolve(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        std::future::pending().await
    }
}

/// The time counts from the name lookup to the last byte.
#[tokio::test]
async fn a_request_has_one_limit_for_all_of_it() {
    let limit = Duration::from_millis(50);
    let client = HttpClient::new(limit, Egress::direct(Arc::new(Silent)));
    let url = "http://idp.example/jwks";
    let got = client.get(url, HeaderMap::new()).await.err().unwrap();
    let posted = client.post(url, HeaderMap::new(), Vec::new()).await;
    for error in [got, posted.err().unwrap()] {
        assert_eq!(error.to_string(), "timed out");
    }
}

/// Whoever makes up a key id and leaves must neither end the fetch that others
/// wait for nor, as nothing would be known then, cause one each time.
#[tokio::test]
async fn a_caller_that_leaves_does_not_end_the_fetch() {
    let golden = document("security_identity_golden.json");
    let body = golden["jwks_fetch"]["cases"][0]["body"].clone();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}/jwks", listener.local_addr().unwrap());
    let client = JwksClient::new(url, loopback(), clock());
    let (mut stream, _) = tokio::select! {
        accepted = listener.accept() => accepted.unwrap(),
        _ = client.key(Some("made-up")) => panic!("nobody answered"),
    };
    let answering = async {
        let body = body.as_str().unwrap();
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
        stream.write_all((head + body).as_bytes()).await.unwrap();
        std::future::pending::<()>().await;
    };
    tokio::select! {
        found = client.key(Some("k1")) => assert!(found.is_ok(), "{found:?}"),
        () = answering => {}
        _ = listener.accept() => panic!("fetched again"),
    }
}

#[tokio::test]
async fn a_key_set_that_nests_too_deep_is_none() {
    // The key of the rows is one that no token here may be signed with.
    let golden = document("security_identity_golden.json");
    let good = golden["jwks_fetch"]["cases"][0]["body"].as_str().unwrap();
    let good = serde_json::from_str::<Value>(good).unwrap()["keys"].to_string();
    for (body, want) in crate::pycompat::nestingcorpus::door("jwks") {
        let (_, rest) = body.split_once(']').unwrap();
        let body = format!("{{\"keys\":{good}{rest}");
        let url = serve(move |_, _| plain(200, &body)).await;
        let client = JwksClient::new(url, loopback(), clock());
        assert_eq!(client.key(Some("k1")).await.is_ok(), want == 1);
    }
}
