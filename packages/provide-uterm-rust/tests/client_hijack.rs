// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The REST client: requests against the `CPython` corpus recorded by
//! `gen_hijackrequests_golden.py`, then the real transport over loopback.

#![cfg(test)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::client::{
    AcquireOptions, BoxFuture, ClientError, EventsOptions, HijackClient, HttpRequest, HttpResponse,
    HttpTransport, PreviousSessionUpdate, QuickConnectOptions, ReqwestTransport, SendOptions,
    TransportError, WatchOptions,
};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/hijackrequests_golden.json"
);

/// Answers every request the same way and keeps what it was asked.
#[derive(Clone)]
struct Canned {
    status: u16,
    body: Vec<u8>,
    seen: Arc<Mutex<Vec<HttpRequest>>>,
}

impl Canned {
    fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
            seen: Arc::default(),
        }
    }

    fn ok() -> Self {
        Self::new(200, r#"{"ok":true}"#)
    }

    fn client(&self) -> HijackClient {
        HijackClient::builder("http://server.test")
            .transport(self.clone())
            .build()
            .unwrap()
    }

    fn last(&self) -> HttpRequest {
        self.seen.lock().unwrap().last().unwrap().clone()
    }

    fn last_body(&self) -> Value {
        serde_json::from_slice(&self.last().body.unwrap()).unwrap()
    }
}

impl HttpTransport for Canned {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.seen.lock().unwrap().push(request);
        let response = HttpResponse {
            status: self.status,
            body: self.body.clone(),
        };
        Box::pin(async { Ok(response) })
    }
}

/// Runs the corpus case called `name`.
async fn invoke(c: &HijackClient, name: &str) -> Result<Value, ClientError> {
    let send = |prompt: Option<&str>, regex: Option<&str>| SendOptions {
        expect_prompt_id: prompt.map(Into::into),
        expect_regex: regex.map(Into::into),
        ..SendOptions::default()
    };
    let update = |owner: Option<&str>, visibility: Option<&str>| PreviousSessionUpdate {
        owner: owner.map(Into::into),
        visibility: visibility.map(Into::into),
    };
    let object = match name {
        "acquiring a hijack" | "a created answer" => {
            c.acquire("w1", &AcquireOptions::default()).await
        }
        "acquiring with an owner and a lease" => {
            let options = AcquireOptions {
                owner: "ada".into(),
                lease_s: 30,
            };
            c.acquire("w1", &options).await
        }
        "a heartbeat" => c.heartbeat("w1", "h1", None).await,
        "a heartbeat with a lease" => c.heartbeat("w1", "h1", Some(15)).await,
        "sending keys" => c.send("w1", "h1", "ls\n", &SendOptions::default()).await,
        "keys that are held for approval" => {
            c.send("w1", "h1", "sudo id\n", &SendOptions::default())
                .await
        }
        "keys that are kept until the line is complete" => {
            c.send("w1", "h1", "su", &SendOptions::default()).await
        }
        "sending keys with an expected prompt" => {
            c.send("w1", "h1", "ls\n", &send(Some("p1"), None)).await
        }
        "sending keys with an expected pattern" => {
            c.send("w1", "h1", "ls\n", &send(None, Some("^\\$ "))).await
        }
        "sending keys with both expectations and timings" => {
            let options = SendOptions {
                timeout_ms: 50,
                poll_interval_ms: 5,
                ..send(Some("p1"), Some("x"))
            };
            c.send("w1", "h1", "ls\n", &options).await
        }
        "stepping"
        | "a refusal"
        | "a server fault"
        | "a redirect"
        | "an answer that is not json" => c.step("w1", "h1").await,
        "releasing" | "an answer with no content" => c.release("w1", "h1").await,
        "a snapshot" => c.snapshot("w1", "h1", None).await,
        "a snapshot with a wait" => c.snapshot("w1", "h1", Some(10)).await,
        "events" => c.events("w1", "h1", &EventsOptions::default()).await,
        "events after a sequence" => {
            let options = EventsOptions {
                after_seq: 7,
                limit: 5,
            };
            c.events("w1", "h1", &options).await
        }
        "a screenshot" => c.gui_screenshot("w1", "h1").await,
        "a click" => c.gui_click("w1", "h1", (10, 20), "left").await,
        "a right click" => c.gui_click("w1", "h1", (10, 20), "right").await,
        "typing" => c.gui_type("w1", "h1", "hello").await,
        "a key" => c.gui_key("w1", "h1", "Return").await,
        "a drag" => c.gui_drag("w1", "h1", (1, 2), (3, 4)).await,
        "setting the input mode" => c.set_input_mode("w1", "hijack").await,
        "disconnecting a worker" => c.disconnect_worker("w1").await,
        "health" => c.health().await,
        "one session" => c.get_session("sess-1").await,
        "setting a session's mode" => c.set_session_mode("sess-1", "hijack").await,
        "listing sessions" => return c.list_sessions().await,
        "a session snapshot" => return c.session_snapshot("sess-1").await,
        "a session's events" => return c.session_events("sess-1", None).await,
        "a session's events with a limit" => return c.session_events("sess-1", Some(5)).await,
        "listing previous sessions" => return c.list_previous_sessions().await,
        "one previous session" => return c.get_previous_session("sess-1").await,
        "setting a previous session's owner" => {
            let update = update(Some("blackbetty:7"), None);
            return c.update_previous_session("sess-1", &update).await;
        }
        "setting a previous session's visibility" => {
            let update = update(None, Some("private"));
            return c.update_previous_session("sess-1", &update).await;
        }
        "setting a previous session's owner and visibility" => {
            let update = update(Some("blackbetty:7"), Some("operator"));
            return c.update_previous_session("sess-1", &update).await;
        }
        other => panic!("no call for corpus case {other:?}"),
    };
    object.map(Value::Object)
}

#[tokio::test]
async fn requests_match_the_reference() {
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap();
    let cases = corpus["calls"].as_array().unwrap();
    assert_eq!(cases.len(), 42);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let body = if case["no_json"] == true {
            String::new()
        } else {
            let served = case.get("served").unwrap_or(&case["answer"]);
            served.to_string()
        };
        let status = u16::try_from(case["status"].as_u64().unwrap()).unwrap();
        let transport = Canned::new(status, body);
        let result = invoke(&transport.client(), name).await;

        assert_eq!(result.is_ok(), case["ok"] == true, "{name}");
        let answer = result.unwrap_or_else(|error| {
            assert_eq!(error.status(), Some(status), "{name}");
            error.body()
        });
        assert_eq!(answer, case["answer"], "{name}");

        let seen = transport.seen.lock().unwrap();
        let [request] = seen.as_slice() else {
            panic!("{name}: {} requests", seen.len());
        };
        let want = &case["calls"][0];
        assert_eq!(request.method.as_str(), want["method"], "{name}");
        assert_eq!(request.url.path(), want["path"], "{name}");
        let json: Option<Value> = request
            .body
            .as_ref()
            .map(|b| serde_json::from_slice(b).unwrap());
        assert_eq!(json.unwrap_or_default(), want["json"], "{name}");
        let query: Map<String, Value> = request
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), serde_json::from_str(&v).unwrap()))
            .collect();
        let want_query = want["params"].as_object().cloned().unwrap_or_default();
        assert_eq!(query, want_query, "{name}");
    }
}

#[tokio::test]
async fn watching_sends_only_the_filters_set_and_outlasts_the_poll() {
    let transport = Canned::new(200, "[]");
    let client = transport.client();
    let options = WatchOptions {
        event_types: Some("output,error".into()),
        pattern: Some("ERR.*".into()),
        timeout_ms: 100,
        max_events: 5,
    };
    client.watch_session_events("s1", &options).await.unwrap();
    let request = transport.last();
    assert_eq!(
        request.url.query(),
        Some("timeout_ms=100&max_events=5&event_types=output%2Cerror&pattern=ERR.*")
    );
    assert_eq!(request.timeout, Duration::from_millis(5100));

    client
        .watch_session_events("s1", &WatchOptions::default())
        .await
        .unwrap();
    assert_eq!(
        transport.last().url.query(),
        Some("timeout_ms=5000&max_events=50")
    );

    let forever = WatchOptions {
        timeout_ms: u32::MAX,
        ..WatchOptions::default()
    };
    let error = client
        .watch_session_events("s1", &forever)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        ClientError::InvalidParameter {
            name: "timeout",
            ..
        }
    ));
}

#[tokio::test]
async fn session_control_and_quick_connect() {
    let transport = Canned::ok();
    let client = transport.client();
    client.connect_session("s1").await.unwrap();
    assert_eq!(transport.last().url.path(), "/api/sessions/s1/connect");
    client.disconnect_session("s1").await.unwrap();
    assert_eq!(transport.last().url.path(), "/api/sessions/s1/disconnect");

    let options = QuickConnectOptions {
        display_name: Some("Ephemeral".into()),
        config: Map::from_iter([("host".into(), "h".into()), ("port".into(), 23.into())]),
    };
    client.quick_connect("shell", &options).await.unwrap();
    assert_eq!(
        transport.last_body(),
        json!({"connector_type": "shell", "display_name": "Ephemeral", "host": "h", "port": 23})
    );
    client
        .quick_connect("shell", &QuickConnectOptions::default())
        .await
        .unwrap();
    assert_eq!(transport.last_body(), json!({"connector_type": "shell"}));

    let body = Map::from_iter([("a".into(), 1.into())]);
    client.post("/api/custom", Some(body)).await.unwrap();
    assert_eq!(transport.last_body(), json!({"a": 1}));
    assert!(client.post("/api/../keys", None).await.is_err());
}

#[tokio::test]
async fn no_method_sends_a_forged_id() {
    let transport = Canned::ok();
    let c = transport.client();
    let (bad, hj) = ("../../api/keys", "hj");
    let events = EventsOptions::default();
    let refusals = [
        c.acquire(bad, &AcquireOptions::default()).await,
        c.heartbeat(bad, hj, None).await,
        c.send(bad, hj, "x", &SendOptions::default()).await,
        c.step(bad, hj).await,
        c.release(bad, hj).await,
        c.snapshot("w1", bad, None).await,
        c.events(bad, hj, &events).await,
        c.gui_screenshot("w1", bad).await,
        c.gui_click("w1", bad, (0, 0), "left").await,
        c.gui_type("w1", bad, "t").await,
        c.gui_key("w1", "..", "Enter").await,
        c.gui_drag("w1", "a/b", (0, 0), (1, 1)).await,
        c.set_input_mode(bad, "open").await,
        c.disconnect_worker(bad).await,
        c.get_session(bad).await,
        c.set_session_mode(bad, "open").await,
        c.connect_session(bad).await,
        c.disconnect_session(bad).await,
    ];
    let watch = WatchOptions::default();
    let update = PreviousSessionUpdate::default();
    let more = [
        c.session_snapshot(bad).await,
        c.session_events(bad, None).await,
        c.watch_session_events(bad, &watch).await,
        c.get_previous_session(bad).await,
        c.update_previous_session(bad, &update).await,
    ];
    let refused = refusals.iter().map(|r| r.as_ref().err());
    for error in refused.chain(more.iter().map(|r| r.as_ref().err())) {
        assert!(matches!(error, Some(ClientError::InvalidId { .. })));
    }
    assert!(transport.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refusals_map_to_their_status() {
    type Check = fn(&provide_uterm::client::ApiError) -> bool;
    let checks: [(u16, Check); 6] = [
        (400, |e| e.is_bad_request()),
        (401, |e| e.is_unauthorized()),
        (403, |e| e.is_forbidden()),
        (404, |e| e.is_not_found()),
        (409, |e| e.is_conflict()),
        (429, |e| e.is_rate_limited()),
    ];
    for (status, check) in checks {
        let client = Canned::new(status, r#"{"error":"boom"}"#).client();
        let error = client.step("w1", "h1").await.unwrap_err();
        let api = error.api().unwrap();
        assert_eq!((api.status, api.message.as_str()), (status, "boom"));
        for (other, predicate) in checks {
            assert_eq!(predicate(api), other == status);
        }
        assert!(check(api));
        assert_eq!(
            error.to_string(),
            format!("hijack request failed (status {status}): boom")
        );
    }
}

/// Go `TestExtractErrorPrefersDetailThenError`, `TestExtractErrorArrayBody`.
#[tokio::test]
async fn the_message_is_what_the_server_said() {
    for (body, want) in [
        (r#"{"detail":"unknown session"}"#, "unknown session"),
        (r#"{"error":"no worker connected"}"#, "no worker connected"),
        (r#"{"detail":"d","error":"e"}"#, "d"),
        (r#"{"detail":["x"],"error":"e"}"#, "e"),
        ("boom-text", r#"{"raw":"boom-text"}"#),
        ("[1,2,3]", "[1,2,3]"),
        (r#"{"token":"s3cret"}"#, r#"{"token":"***"}"#),
    ] {
        let error = Canned::new(500, body)
            .client()
            .list_sessions()
            .await
            .unwrap_err();
        assert_eq!(error.api().unwrap().message, want);
    }
}

#[tokio::test]
async fn an_object_endpoint_wraps_any_other_value() {
    let health = Canned::new(200, "[1,2]").client().health().await.unwrap();
    assert_eq!(Value::Object(health), json!({"raw": [1, 2]}));
}

#[test]
fn settings_are_validated() {
    let build = |url: &str| HijackClient::new(url).unwrap_err().to_string();
    for url in [
        "",
        "server",
        "ftp://server",
        "http://\u{7f}bad",
        "http://h/?q=1",
        "http://h/#f",
    ] {
        assert!(build(url).starts_with("invalid base_url: "), "{url}");
    }
    let base = || HijackClient::builder("http://h").transport(Canned::ok());
    for (builder, name) in [
        (base().timeout(Duration::ZERO), "timeout"),
        (base().timeout(Duration::from_secs(3601)), "timeout"),
        (base().max_response_bytes(0), "max_response_bytes"),
        (base().max_response_bytes(usize::MAX), "max_response_bytes"),
        (base().entity_prefix("agent"), "entity_prefix"),
        (base().entity_prefix("/a/../b"), "entity_prefix"),
        (base().header("bad name", "v"), "header"),
        (base().bearer_token("s3cret\r\nX-Evil: 1"), "header"),
    ] {
        let error = builder.build().unwrap_err().to_string();
        assert!(error.starts_with(&format!("invalid {name}: ")), "{error}");
        assert!(!error.contains("s3cret"));
    }
}

#[tokio::test]
async fn settings_reach_the_request() {
    let transport = Canned::ok();
    let client = HijackClient::builder("https://h.example/uterm/")
        .entity_prefix("/agent/")
        .header("X-Custom", "val")
        .bearer_token("t0ken")
        .transport(transport.clone())
        .build()
        .unwrap();
    client
        .acquire("w1", &AcquireOptions::default())
        .await
        .unwrap();
    let request = transport.last();
    assert_eq!(
        request.url.as_str(),
        "https://h.example/uterm/agent/w1/hijack/acquire"
    );
    assert_eq!(request.headers["x-custom"], "val");
    assert_eq!(request.headers["authorization"], "Bearer t0ken");
    assert_eq!(request.headers["content-type"], "application/json");
}

#[tokio::test]
async fn debug_output_never_shows_a_credential() {
    let transport = Canned::new(500, r#"{"token":"s3cret"}"#);
    let client = HijackClient::builder("http://user:s3cret@h") // pragma: allowlist secret
        .bearer_token("s3cret")
        .transport(transport.clone())
        .build()
        .unwrap();
    let error = client.health().await.unwrap_err();
    let request = transport.last();
    let response = transport.execute(request.clone()).await;
    for text in [
        format!("{client:?}"),
        format!("{request:?} {:?}", request.headers),
        format!("{response:?}"),
        format!("{error:?} {error}"),
    ] {
        assert!(!text.contains("s3cret"), "{text}");
    }
}

/// Never answers.
struct Hung;

impl HttpTransport for Hung {
    fn execute(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test(start_paused = true)]
async fn the_deadline_holds_whatever_the_transport_does() {
    let client = HijackClient::builder("http://h")
        .transport(Arc::new(Hung))
        .build()
        .unwrap();
    let error = client.health().await.unwrap_err();
    assert!(matches!(
        error,
        ClientError::Transport(TransportError::Timeout)
    ));
    assert_eq!(error.body(), json!({"error": "request timed out"}));
}

#[tokio::test]
async fn an_oversized_body_is_refused_whatever_the_transport_does() {
    let client = HijackClient::builder("http://h")
        .max_response_bytes(4)
        .transport(Canned::ok())
        .build()
        .unwrap();
    let error = client.health().await.unwrap_err();
    assert!(matches!(
        error,
        ClientError::Transport(TransportError::ResponseTooLarge(4))
    ));
}

/// Serves `response` once per connection and returns the base URL; each raw
/// request is sent to the receiver.
async fn serve(response: &'static [u8]) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut buf = [0; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let length = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")?
                                .parse()
                                .ok()
                        })
                        .unwrap_or(0);
                    body.len() >= length
                });
                if complete || n == 0 {
                    let _ = tx.send(text);
                    break;
                }
            }
            let _ = socket.write_all(response).await;
            let _ = socket.shutdown().await;
        }
    });
    (url, rx)
}

#[tokio::test]
async fn the_default_transport_speaks_http() {
    let (url, mut seen) =
        serve(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}")
            .await;
    let client = HijackClient::builder(url)
        .bearer_token("t")
        .build()
        .unwrap();
    let answer = client
        .acquire("w1", &AcquireOptions::default())
        .await
        .unwrap();
    assert_eq!(answer["ok"], true);
    let request = seen.recv().await.unwrap();
    assert!(request.starts_with("POST /worker/w1/hijack/acquire HTTP/1.1\r\n"));
    assert!(request.contains("authorization: Bearer t\r\n"));
    assert!(request.ends_with(r#"{"owner":"operator","lease_s":90}"#));
}

#[tokio::test]
async fn a_redirect_is_an_answer_not_a_new_request() {
    let (target, mut reached) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").await;
    let location = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {target}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (url, _seen) = serve(location.leak().as_bytes()).await;
    let error = HijackClient::new(url).unwrap().health().await.unwrap_err();
    assert_eq!(error.status(), Some(307));
    assert!(reached.try_recv().is_err());
}

#[tokio::test]
async fn a_body_past_the_limit_is_not_read() {
    // Chunked, so nothing announces the size.
    let (url, _seen) = serve(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n0123456789abcdef\r\n0\r\n\r\n",
    )
    .await;
    let client = HijackClient::builder(url)
        .max_response_bytes(8)
        .build()
        .unwrap();
    assert!(matches!(
        client.health().await,
        Err(ClientError::Transport(TransportError::ResponseTooLarge(8)))
    ));
}

#[tokio::test]
async fn a_cut_off_body_and_a_closed_port_are_transport_errors() {
    let (url, _seen) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc").await;
    let error = HijackClient::new(url).unwrap().health().await.unwrap_err();
    assert!(matches!(
        error,
        ClientError::Transport(TransportError::Failed(_))
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://user:s3cret@{}", listener.local_addr().unwrap()); // pragma: allowlist secret
    drop(listener);
    let error = HijackClient::new(url).unwrap().health().await.unwrap_err();
    assert_eq!(error.status(), None);
    let text = error.to_string();
    assert!(text.starts_with("hijack transport error: "), "{text}");
    assert!(
        !text.contains("s3cret") && !text.contains("/api/health"),
        "{text}"
    );
}

#[tokio::test]
async fn an_unknown_certificate_is_refused() {
    let key = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![key.cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(key.signing_key.serialize_der().into()),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            assert!(acceptor.accept(socket).await.is_err());
        }
    });
    let error = HijackClient::new(format!("https://localhost:{port}"))
        .unwrap()
        .health()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("certificate"), "{error}");

    let error = provide_uterm::client::ControlWsClient::connect(
        &format!("wss://localhost:{port}/ws/browser/x/term"),
        &provide_uterm::client::DialOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("certificate"), "{error}");
}

/// Records the raw status under the library, as the conformance driver does.
struct Recording {
    inner: ReqwestTransport,
    statuses: Arc<Mutex<Vec<u16>>>,
}

impl HttpTransport for Recording {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async {
            let response = self.inner.execute(request).await?;
            self.statuses.lock().unwrap().push(response.status);
            Ok(response)
        })
    }
}

#[tokio::test]
async fn a_wrapping_transport_sees_the_raw_status() {
    let (url, _seen) =
        serve(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
    let statuses = Arc::<Mutex<Vec<u16>>>::default();
    let client = HijackClient::builder(url)
        .transport(Recording {
            inner: ReqwestTransport::new().unwrap(),
            statuses: statuses.clone(),
        })
        .build()
        .unwrap();
    client.health().await.unwrap();
    assert_eq!(*statuses.lock().unwrap(), [201]);
}

proptest! {
    /// The server is untrusted: any status and body give a value or a typed
    /// error whose text can be shown.
    #[test]
    fn any_answer_is_handled(status in 100u16..600, body in prop::collection::vec(any::<u8>(), 0..64)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let client = Canned::new(status, body).client();
        let result = runtime.block_on(client.list_sessions());
        prop_assert_eq!(result.is_ok(), (200..300).contains(&status));
        if let Err(error) = result {
            prop_assert_eq!(error.status(), Some(status));
            let shown = format!("{error} {error:?}");
            prop_assert!(shown.contains(&status.to_string()));
        }
    }

    /// Whatever text is sent as keys arrives intact.
    #[test]
    fn keys_survive_the_request_body(keys in any::<String>()) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let transport = Canned::ok();
        let client = transport.client();
        runtime.block_on(client.send("w", "h", &keys, &SendOptions::default())).unwrap();
        prop_assert_eq!(&transport.last_body()["keys"], &Value::from(keys));
    }
}
