// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The live driver as a client, against a server that remembers what it was
//! asked. Go `livedriver/client_test.go`, `actions_test.go`,
//! `observe_test.go`.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use provide_uterm::livedriver::{
    run_scenario, ClientOptions, RunStatus, Scenario, ScenarioResult, BAD_TOKEN, NON_JSON_BODY,
};
use provide_uterm::serverconfig::Secret;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// What came in.
#[derive(Debug, Clone, Default, PartialEq)]
struct Asked {
    /// The method, the path and the query.
    line: String,
    authorization: String,
    body: String,
}

/// Answers the requests one after the other with these; then with the last.
struct Server {
    url: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}

/// A status of 0 hangs up without an answer, 1 never answers.
type Answer = (u16, &'static str);

async fn read(stream: &mut TcpStream) -> Option<Asked> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.ok()?);
    }
    let head = String::from_utf8(head).ok()?;
    let field = |name: &str| {
        let mut lines = head.lines().filter_map(|line| line.split_once(": "));
        let found = lines.find(|(key, _)| key.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.to_owned()).unwrap_or_default()
    };
    let mut body = vec![0; field("content-length").parse().unwrap_or(0)];
    stream.read_exact(&mut body).await.ok()?;
    let line = head.lines().next()?.strip_suffix(" HTTP/1.1")?;
    Some(Asked {
        line: line.to_owned(),
        authorization: field("authorization"),
        body: String::from_utf8(body).ok()?,
    })
}

impl Server {
    async fn new(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let asked = Arc::<Mutex<Vec<Asked>>>::default();
        let seen = Arc::clone(&asked);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut stream, _)) = listener.accept().await {
                let Some(request) = read(&mut stream).await else {
                    continue;
                };
                let count = {
                    let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
                    seen.push(request);
                    seen.len()
                };
                let (status, body) = answers[(count - 1).min(answers.len() - 1)];
                match status {
                    0 => {}
                    1 => held.push(stream),
                    _ => {
                        let answer = format!(
                            "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(answer.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    }
                }
            }
        });
        Self { url, asked }
    }

    fn asked(&self) -> Vec<Asked> {
        let asked = self.asked.lock();
        asked.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Runs `steps` with a token of `tok`.
    async fn run(&self, steps: Value) -> ScenarioResult {
        run_at(&self.url, "tok", json!({"id": "010_t", "steps": steps})).await
    }
}

async fn run_at(url: &str, token: &str, scenario: Value) -> ScenarioResult {
    let scenario = Scenario::parse(scenario.to_string().as_bytes()).expect("a scenario");
    let options = ClientOptions {
        base_url: url.to_owned(),
        token: Secret::new(token),
    };
    let run = run_scenario(&scenario, &options);
    let run = tokio::time::timeout(Duration::from_secs(20), run);
    run.await.expect("in time")
}

fn ids(result: &ScenarioResult) -> Vec<&str> {
    result.steps.iter().map(|step| step.id.as_str()).collect()
}

#[tokio::test]
async fn every_action_asks_for_its_own() {
    let server = Server::new(vec![(200, r#"{"ok":true}"#)]).await;
    for (step, line, body) in [
        (json!({"action": "health"}), "GET /api/health", ""),
        (json!({"action": "list_sessions"}), "GET /api/sessions", ""),
        (
            json!({"action": "get_session", "session_id": "s1"}),
            "GET /api/sessions/s1",
            "",
        ),
        (
            json!({"action": "session_snapshot", "session_id": "s1"}),
            "GET /api/sessions/s1/snapshot",
            "",
        ),
        (
            json!({"action": "session_events", "session_id": "s1", "limit": 7}),
            "GET /api/sessions/s1/events?limit=7",
            "",
        ),
        (
            json!({"action": "session_events", "session_id": "s1"}),
            "GET /api/sessions/s1/events?limit=100",
            "",
        ),
        (
            json!({"action": "set_input_mode", "session_id": "s1", "input_mode": "hijack"}),
            "POST /api/sessions/s1/mode",
            r#"{"input_mode":"hijack"}"#,
        ),
        (
            json!({"action": "hijack_acquire", "worker_id": "w1"}),
            "POST /worker/w1/hijack/acquire",
            r#"{"lease_s":90,"owner":"operator"}"#,
        ),
        (
            json!({"action": "hijack_acquire", "worker_id": "w1", "owner": "tester", "lease_s": 5}),
            "POST /worker/w1/hijack/acquire",
            r#"{"lease_s":5,"owner":"tester"}"#,
        ),
        (
            json!({"action": "hijack_heartbeat", "worker_id": "w1", "hijack_id": "h1"}),
            "POST /worker/w1/hijack/h1/heartbeat",
            r#"{"lease_s":90}"#,
        ),
        (
            json!({"action": "hijack_send", "worker_id": "w1", "hijack_id": "h1", "keys": "hi\n"}),
            "POST /worker/w1/hijack/h1/send",
            r#"{"keys":"hi\n","poll_interval_ms":120,"timeout_ms":2000}"#,
        ),
        (
            json!({"action": "hijack_step", "worker_id": "w1", "hijack_id": "h1"}),
            "POST /worker/w1/hijack/h1/step",
            "",
        ),
        (
            json!({"action": "hijack_snapshot", "worker_id": "w1", "hijack_id": "h1"}),
            "GET /worker/w1/hijack/h1/snapshot?wait_ms=1500",
            "",
        ),
        (
            json!({"action": "hijack_release", "worker_id": "w1", "hijack_id": "h1"}),
            "POST /worker/w1/hijack/h1/release",
            "",
        ),
        (
            json!({"action": "http_get", "path": "/api/x?y=1"}),
            "GET /api/x?y=1",
            "",
        ),
        (
            json!({"action": "http_post", "path": "/api/x", "body": {"b": 1, "a": 2.0}}),
            "POST /api/x",
            r#"{"b":1,"a":2.0}"#,
        ),
    ] {
        let mut named = step.clone();
        named["id"] = "x".into();
        let result = server.run(json!([named])).await;
        assert_eq!(result.status, RunStatus::Completed, "{result:?}");
        let fields = &result.steps[0].fields;
        assert_eq!((fields.status, fields.ok), (Some(200), true));
        let asked = server.asked().pop().expect("asked");
        assert_eq!(asked.line, line);
        let json = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_default();
        assert_eq!(json(&asked.body), json(body), "{step}");
        assert_eq!(asked.authorization, "Bearer tok");
    }
}

#[tokio::test]
async fn a_step_presents_what_it_says() {
    let server = Server::new(vec![(200, "{}")]).await;
    for action in [
        json!({"action": "health"}),
        json!({"action": "http_get", "path": "/"}),
    ] {
        for (auth, token, want) in [
            ("token", "tok", "Bearer tok".to_owned()),
            ("", "tok", "Bearer tok".to_owned()),
            ("none", "tok", String::new()),
            ("bad", "tok", format!("Bearer {BAD_TOKEN}")),
            ("token", "", String::new()),
        ] {
            let mut step = action.clone();
            step["id"] = "x".into();
            step["auth"] = auth.into();
            // The slash at the end is not doubled.
            let url = format!("{}/", server.url);
            run_at(&url, token, json!({"id": "t", "steps": [step]})).await;
            let asked = server.asked().pop().expect("asked");
            assert_eq!(asked.authorization, want);
            assert!(!asked.line.contains("//"), "{}", asked.line);
        }
    }
}

/// The library says no more than that it failed.
#[tokio::test]
async fn a_refusal_is_told_apart_underneath_the_library() {
    let step = json!([{"id": "x", "action": "get_session", "session_id": "s"}]);
    for status in [401, 403, 404, 429, 500] {
        let server = Server::new(vec![(status, r#"{"detail":"no"}"#)]).await;
        let result = server.run(step.clone()).await;
        assert_eq!(result.status, RunStatus::Completed);
        let fields = &result.steps[0].fields;
        assert_eq!((fields.status, fields.ok), (Some(status), false));
        assert_eq!(fields.body, json!({"detail": "no"}));
        assert_eq!(fields.error, None, "a refusal is an answer");
    }
    let server = Server::new(vec![(404, "404 page not found\n")]).await;
    let result = server.run(step).await;
    assert_eq!(result.steps[0].fields.body, NON_JSON_BODY);
}

#[tokio::test]
async fn every_time_a_step_is_repeated_counts() {
    let server = Server::new(vec![(200, "{}"), (0, ""), (429, "{}")]).await;
    let flood = json!([{"id": "flood", "action": "health", "repeat": 4}]);
    let result = server.run(flood).await;
    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(ids(&result), ["flood.0", "flood.1", "flood.2", "flood.3"]);
    let statuses: Vec<_> = result.steps.iter().map(|s| s.fields.status).collect();
    assert_eq!(statuses, [Some(200), None, Some(429), Some(429)]);
    let hung_up = &result.steps[1].fields;
    assert!(!hung_up.ok && hung_up.error.is_some() && hung_up.body.is_null());

    let once = json!([{"id": "once", "action": "health", "repeat": 1}]);
    assert_eq!(ids(&server.run(once).await), ["once"]);
}

#[tokio::test]
async fn a_later_step_uses_an_earlier_answer() {
    let server = Server::new(vec![(200, r#"{"hijack_id":"HJ-7","o":{"k":[1]}}"#)]).await;
    let result = server
        .run(json!([
            {"id": "acq", "action": "hijack_acquire", "worker_id": "w1"},
            {"id": "beat", "action": "hijack_heartbeat", "worker_id": "w1",
             "hijack_id": "${acq.body.hijack_id}", "repeat": 2},
            {"id": "back", "action": "http_post", "path": "/x", "body": "${acq.body.o}"},
        ]))
        .await;
    assert_eq!(ids(&result), ["acq", "beat.0", "beat.1", "back"]);
    let asked = server.asked();
    assert_eq!(asked[1].line, "POST /worker/w1/hijack/HJ-7/heartbeat");
    assert_eq!(asked[1], asked[2]);
    assert_eq!(asked[3].body, r#"{"k":[1]}"#);

    // One that leads nowhere is no observation, and ends the run.
    let result = server
        .run(json!([
            {"id": "acq", "action": "hijack_acquire", "worker_id": "w1"},
            {"id": "snap", "action": "hijack_snapshot", "worker_id": "w1",
             "hijack_id": "${acq.body.nope}"},
            {"id": "never", "action": "health"},
        ]))
        .await;
    assert_eq!(
        (result.status, ids(&result)),
        (RunStatus::Error, vec!["acq"])
    );
    let error = result.error.expect("a reason");
    assert!(error.starts_with("step snap: "), "{error}");
}

#[tokio::test]
async fn a_step_that_cannot_be_done_ends_the_run() {
    let server = Server::new(vec![(200, "{}")]).await;
    for (step, want) in [
        (json!({"action": "teleport"}), "unknown action \"teleport\""),
        (json!({}), "unknown action \"\""),
        (
            json!({"action": "health", "auth": "sideways"}),
            "unknown auth mode \"sideways\"",
        ),
        (json!({"action": "get_session"}), "requires session_id"),
        (json!({"action": "session_snapshot"}), "requires session_id"),
        (json!({"action": "session_events"}), "requires session_id"),
        (
            json!({"action": "set_input_mode", "session_id": "s"}),
            "requires input_mode",
        ),
        (json!({"action": "hijack_acquire"}), "requires worker_id"),
        (
            json!({"action": "hijack_send", "worker_id": "w"}),
            "requires hijack_id",
        ),
        (json!({"action": "http_get"}), "requires path"),
        (json!({"action": "http_post", "path": ""}), "requires path"),
    ] {
        let mut step = step.clone();
        step["id"] = "x".into();
        step["repeat"] = 3.into();
        let steps = json!([step, {"id": "never", "action": "health"}]);
        let result = server.run(steps).await;
        assert_eq!(result.status, RunStatus::Error, "{want}");
        // It is there, so that the harness sees which one it was.
        assert_eq!(ids(&result), ["x.0"]);
        assert!(result.steps[0].fields.error.is_some());
        let error = result.error.expect("a reason");
        assert!(error.starts_with("step x.0: "), "{error}");
        assert!(error.contains(want), "{error}");
    }
    assert_eq!(server.asked().len(), 0);
}

#[tokio::test]
async fn a_scenario_ends_with_its_time_or_before_it_begins() {
    let server = Server::new(vec![(1, "")]).await;
    let scenario = json!({
        "id": "t", "timeout_ms": 50,
        "steps": [{"id": "a", "action": "health"}, {"id": "b", "action": "health"}],
    });
    let result = run_at(&server.url, "", scenario).await;
    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(ids(&result), ["a", "b"]);
    assert!(result.steps.iter().all(|step| step.fields.error.is_some()));

    let scenario = json!({
        "id": "t", "requires": ["hijack.rest", "time.travel", "magic"],
        "steps": [{"id": "a", "action": "health"}],
    });
    let result = run_at(&server.url, "", scenario).await;
    assert_eq!(result.status, RunStatus::Unsupported);
    let error = result.error.expect("a reason");
    assert_eq!(error, "missing capabilities: time.travel, magic");
    assert_eq!(result.steps.len(), 0);
}
