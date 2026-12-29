// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recording store behind a webhook (Go `recording_webhook_test.go`).

#![cfg(test)]

mod server_admin_kit;
mod server_support;

use std::sync::Arc;

use axum::body::Body;
use axum::http::header::LOCATION;
use axum::response::Response;
use provide_uterm::recording::{Event, Meta, MetaPath, Query, Store as _};
use provide_uterm::server::{Metrics, WebhookRecordingStore};
use provide_uterm::serverauth::Egress;
use provide_uterm::serverconfig::{RecordingConfig, Secret};
use serde_json::{json, Value};
use server_admin_kit::{status, until, Names, Received, Receiver};
use server_support::{golden, object, padded_answer};

fn egress(names: Arc<Names>) -> Egress {
    Egress::direct(names)
}

fn store(url: &str, secret: Option<&str>, names: Arc<Names>) -> Arc<WebhookRecordingStore> {
    let secret = secret.map(Secret::from);
    Arc::new(WebhookRecordingStore::new(url, secret, 2.0, egress(names), None).unwrap())
}

/// Asks a store, which blocks, without blocking the test's receiver.
async fn ask<T: Send + 'static>(
    store: &Arc<WebhookRecordingStore>,
    call: impl FnOnce(&WebhookRecordingStore) -> T + Send + 'static,
) -> T {
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || call(&store))
        .await
        .unwrap()
}

fn event(value: Value) -> Event {
    object(value)
}

fn body(text: &str) -> Response {
    Response::new(Body::from(text.to_owned()))
}

/// Go `TestWebhookStorePostsTheLifecycle`.
#[tokio::test]
async fn the_lifecycle_is_posted_in_order() {
    let mut receiver = Receiver::start(|_| status(500)).await;
    let secret = "sesame"; // pragma: allowlist secret
    let store = store(&receiver.url("/rec"), Some(secret), Names::of(&[]));
    let metadata = object(json!({"cols": 80}));
    store.start_session("s1", &metadata).unwrap();
    let events = [event(
        json!({"event": "read", "data": {"screen": "\u{e9}"}}),
    )];
    store.append_events("s1", &events).unwrap();
    store.end_session("s1").unwrap();
    store.retire_session("s1").unwrap();
    for expected in [
        r#"{"session_id":"s1","action":"start","metadata":{"cols":80}}"#,
        "{\"session_id\":\"s1\",\"action\":\"append\",\"events\":[{\"event\":\"read\",\"data\":{\"screen\":\"\u{e9}\"}}]}",
        r#"{"session_id":"s1","action":"end"}"#,
        r#"{"session_id":"s1","action":"retire"}"#,
    ] {
        let got = receiver.next().await;
        assert_eq!((got.method.as_str(), got.target.as_str()), ("POST", "/rec"));
        assert_eq!(got.header("authorization"), Some("Bearer sesame"));
        assert_eq!(got.header("content-type"), Some("application/json"));
        assert_eq!(got.body, expected);
    }
    assert!(!format!("{store:?}").contains("sesame"));
}

/// More of an answer than its limit is none. What is said about a write does
/// not matter, so there the status alone counts.
#[tokio::test]
async fn an_answer_is_read_up_to_its_limit() {
    let corpus = golden("webhookanswers")["answer_limit"].clone();
    let rows = corpus.as_array().unwrap().iter();
    let rows: Vec<_> = rows.filter(|row| row["webhook"] == "recording").collect();
    assert_eq!(rows.len(), 3);
    for row in rows {
        let text = padded_answer(row);
        let length = text.len();
        let mut receiver = Receiver::start(move |_| body(&text)).await;
        let metrics = Arc::new(Metrics::new());
        let store = WebhookRecordingStore::new(
            &receiver.url("/rec"),
            None,
            5.0,
            egress(Names::of(&[])),
            Some(metrics.hook()),
        );
        let store = Arc::new(store.unwrap());
        let meta = ask(&store, |store| store.recording_meta("s1").unwrap()).await;
        assert_eq!(json!(meta.exists), row["taken"], "{length}");
        for _ in 0..2 {
            store.end_session("s1").unwrap();
        }
        for _ in 0..3 {
            receiver.next().await;
        }
        drop(store);
        assert_eq!(metrics.get("recording_webhook_writes_lost_total"), 0);
    }
}

/// A recording the endpoint does not take is not lost in silence.
#[tokio::test]
async fn writes_that_are_not_taken_are_counted() {
    let mut receiver = Receiver::start(|got| {
        status(match got.json()["session_id"].as_str().unwrap() {
            "refused" => 403,
            "broken" => 503,
            "moved" => 302,
            _ => 204,
        })
    })
    .await;
    let metrics = Arc::new(Metrics::new());
    let make = |url: &str| {
        let on_metric = Some(metrics.hook());
        WebhookRecordingStore::new(url, None, 2.0, egress(Names::of(&[])), on_metric).unwrap()
    };
    let store = make(&receiver.url("/rec"));
    let lost = || metrics.get("recording_webhook_writes_lost_total");
    for session in ["fine", "refused", "broken", "moved", "fine"] {
        store.end_session(session).unwrap();
        receiver.next().await;
    }
    until(|| lost() == 3).await;
    // One that cannot be sent counts too.
    let unusable = make("http:///nowhere");
    unusable.end_session("s1").unwrap();
    until(|| lost() == 4).await;
}

/// Go `TestWebhookStoreReads`.
#[tokio::test]
async fn reads_ask_the_endpoint() {
    let answer = |got: &Received| {
        body(if got.target.ends_with("/meta") {
            r#"{"session_id":"elsewhere","exists":true,"size_bytes":42,"path":"/etc/passwd"}"#
        } else {
            r#"{"entries":[{"event":"read","data":{}},"junk"]}"#
        })
    };
    let mut receiver = Receiver::start(answer).await;
    let store = store(&receiver.url("/rec"), None, Names::of(&[]));
    let meta = ask(&store, |store| store.recording_meta("s1").unwrap()).await;
    let expected = Meta {
        session_id: "s1".to_owned(),
        exists: true,
        size_bytes: 42,
        path: MetaPath::Unsupported,
    };
    assert_eq!(meta, expected);
    let query = Query {
        limit: 5,
        offset: Some(3),
        event: Some("read".to_owned()),
    };
    let entries = ask(&store, move |store| {
        store.get_entries("s1", &query).unwrap()
    })
    .await;
    assert_eq!(entries, [event(json!({"event": "read", "data": {}}))]);
    ask(&store, |store| {
        store.get_entries("x\u{e9}", &Query::default()).unwrap()
    })
    .await;
    assert_eq!(store.get_path("s1").unwrap(), None);
    for target in [
        "/rec/s1/meta",
        "/rec/s1/entries?limit=5&offset=3&event=read",
        "/rec/x%C3%A9/entries?limit=200",
    ] {
        let got = receiver.next().await;
        assert_eq!((got.method.as_str(), got.target.as_str()), ("GET", target));
        assert_eq!(got.header("authorization"), None);
    }
}

/// Go `TestWebhookStoreIsBestEffort` and
/// `TestWebhookStoreDoesNotFollowRedirects`.
#[tokio::test]
async fn an_endpoint_that_fails_reads_as_nothing_recorded() {
    let inside = Receiver::start(|_| body(r#"{"exists":true}"#)).await;
    let location = inside.url("/");
    let answers: Vec<Box<dyn Fn() -> Response + Send + Sync>> = vec![
        Box::new(|| status(500)),
        Box::new(|| status(204)),
        Box::new(|| body("not json")),
        Box::new(|| body("[1]")),
        Box::new(|| body(r#"{"entries": 7, "exists": "yes", "size_bytes": -1}"#)),
        // Past what is read of an answer.
        Box::new(|| body(&format!("{{\"exists\":true}}{}", " ".repeat(17 << 20)))),
        Box::new(move || {
            let mut response = status(302);
            let location = location.parse().unwrap();
            response.headers_mut().insert(LOCATION, location);
            response
        }),
    ];
    for (index, answer) in answers.into_iter().enumerate() {
        let receiver = Receiver::start(move |_| answer()).await;
        let store = store(&receiver.url(""), None, Names::of(&[]));
        let read = ask(&store, |store| {
            let entries = store.get_entries("s1", &Query::default()).unwrap();
            (store.recording_meta("s1").unwrap(), entries)
        });
        let (meta, entries) = read.await;
        assert_eq!((meta.exists, meta.size_bytes), (false, 0), "{index}");
        assert!(entries.is_empty(), "{index}");
    }
    let mut inside = inside;
    assert!(inside.is_quiet(), "the redirect was not followed");
}

/// Go `TestWebhookStoreHonoursTheEgressGuard`: the names of the shared golden
/// that resolve to a metadata service get nothing, and an internal one does.
#[tokio::test]
async fn metadata_services_are_never_asked() {
    let mut receiver = Receiver::start(|_| body(r#"{"exists":true}"#)).await;
    let names = Names::of(&[
        ("metadata.example", &["169.254.169.254"]),
        ("mixed.example", &["127.0.0.1", "169.254.169.254"]),
        ("wrapped.example", &["64:ff9b::a9fe:a9fe"]),
        ("empty.example", &[]),
        ("internal.example", &["127.0.0.1"]),
    ]);
    let port = receiver.port;
    let mut urls: Vec<String> = ["metadata", "mixed", "wrapped", "empty", "broken"]
        .iter()
        .map(|name| format!("http://{name}.example:{port}"))
        .collect();
    // The parser would take the path for the host.
    urls.push(format!("http:///127.0.0.1:{port}"));
    let golden = golden("egress");
    let cases = golden["webhooks"].as_array().unwrap();
    let literal = |case: &&Value| !case["blocked"].is_null();
    urls.extend(
        cases
            .iter()
            .filter(literal)
            .map(|case| case["url"].as_str().unwrap().to_owned()),
    );
    assert_eq!(urls.len(), 6 + 9);
    for url in urls {
        let store = store(&url, None, names.clone());
        store.end_session("s1").unwrap();
        let meta = ask(&store, |store| store.recording_meta("s1").unwrap()).await;
        assert!(!meta.exists, "{url}");
    }
    assert!(receiver.is_quiet());
    let internal = store(&format!("http://internal.example:{port}"), None, names);
    let meta = ask(&internal, |store| store.recording_meta("s1").unwrap()).await;
    assert!(meta.exists);
    receiver.next().await;
}

/// Recording goes on at full speed while the endpoint hangs, and what cannot
/// wait is dropped.
#[tokio::test]
async fn a_slow_endpoint_never_holds_up_recording() {
    // Accepts no connection: the backlog takes it and nobody answers.
    let deaf = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", deaf.local_addr().unwrap());
    // The endpoint is given a minute to answer and the calls must return in
    // well under that: a single call that waited for it would not, however
    // busy the machine running the test is.
    let endpoint_timeout_s = 60.0;
    let store = Arc::new(
        WebhookRecordingStore::new(&url, None, endpoint_timeout_s, egress(Names::of(&[])), None)
            .unwrap(),
    );
    let started = std::time::Instant::now();
    let large = [event(json!({"event": "read", "data": "x".repeat(1 << 20)}))];
    for _ in 0..40 {
        store.append_events("s1", &large).unwrap();
    }
    for _ in 0..2000 {
        store.end_session("s1").unwrap();
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

#[test]
fn a_configuration_names_the_endpoint() {
    let mut config = RecordingConfig::default();
    assert!(
        WebhookRecordingStore::from_config(&config, egress(Names::of(&[])), None)
            .unwrap()
            .is_none()
    );
    config.webhook_url = Some("https://recorder.example/rec".to_owned());
    assert!(
        WebhookRecordingStore::from_config(&config, egress(Names::of(&[])), None)
            .unwrap()
            .is_some()
    );
}
