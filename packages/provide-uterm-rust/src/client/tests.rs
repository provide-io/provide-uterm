// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` guard corpus (`gen_hijackclient_golden.py`) and holds
//! the redaction properties.

use proptest::prelude::*;
use serde_json::{json, Value};

use super::hijack::safe_id;
use super::sanitize::sanitize;
use super::{
    error_chain, BoxFuture, HijackClient, HttpRequest, HttpResponse, HttpTransport, TransportError,
};
use crate::pycompat::strategies;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/hijackclient_golden.json"
);

fn golden(section: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(GOLDEN).unwrap();
    let corpus: Value = serde_json::from_str(&text).unwrap();
    corpus[section].as_array().unwrap().clone()
}

#[test]
fn ids_match_the_reference() {
    let cases = golden("ids");
    assert_eq!(cases.len(), 25);
    for case in cases {
        let got = match safe_id(case["id"].as_str().unwrap(), "worker_id") {
            Ok(id) => json!({ "value": id }),
            Err(error) => json!({ "error": error.to_string() }),
        };
        let key = if case["ok"] == true { "value" } else { "error" };
        assert_eq!(got[key], case[key], "{}", case["name"]);
    }
}

#[test]
fn sanitizing_matches_the_reference() {
    let cases = golden("sanitized");
    assert_eq!(cases.len(), 26);
    for case in cases {
        assert_eq!(
            sanitize(&case["value"]),
            case["sanitized"],
            "{}",
            case["name"]
        );
    }
}

/// Refuses every request, naming the credential it came with.
struct Echo;

impl HttpTransport for Echo {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let given = request.headers["authorization"].to_str().unwrap();
        // Past the length a string is cut at, so a piece would be left of a
        // token that is cut first.
        let detail = format!("{}{given} refused", "x".repeat(490));
        let body = json!({"detail": detail, "input": [given]}).to_string();
        let status = 401;
        let body = body.into_bytes();
        Box::pin(std::future::ready(Ok(HttpResponse { status, body })))
    }
}

/// The log line shows the body the error does.
#[tokio::test]
async fn a_refusal_does_not_repeat_the_credential() {
    let client = HijackClient::builder("http://server.test")
        .bearer_token("tok-123456")
        .transport(Echo)
        .build()
        .unwrap();
    let error = client.health().await.unwrap_err();
    let refusal = error.api().unwrap();
    assert_eq!(refusal.body["input"], json!(["***"]));
    let shown = format!("{error} {error:?} {}", refusal.body);
    assert!(
        shown.contains("refused") && !shown.contains("tok-"),
        "{shown}"
    );
}

#[test]
fn long_text_is_cut_by_character_not_byte() {
    let text = "é".repeat(501);
    assert_eq!(sanitize(&json!(text)), json!("é".repeat(500) + "..."));
    assert_eq!(sanitize(&json!("é".repeat(500))), json!("é".repeat(500)));
}

#[test]
fn an_error_chain_names_each_cause_once() {
    #[derive(Debug, thiserror::Error)]
    #[error("outer")]
    struct Outer(#[source] std::io::Error);
    let error = Outer(std::io::Error::other("inner"));
    assert_eq!(error_chain(&error), "outer: inner");
}

proptest! {
    #[test]
    fn an_accepted_id_is_one_segment(id in "\\PC{0,12}") {
        if safe_id(&id, "id").is_ok() {
            let url = reqwest::Url::parse(&format!("http://h/a/{id}/b")).unwrap();
            prop_assert_eq!(url.path(), format!("/a/{id}/b"));
        }
    }

    #[test]
    fn nothing_under_a_sensitive_key_survives(
        prefix in "[a-z_]{0,4}",
        part in prop::sample::select(vec!["token", "SECRET", "Password", "key", "auth", "session_id"]),
        value in strategies::json(),
    ) {
        let key = format!("{prefix}{part}");
        let got = sanitize(&json!({ "nested": [{ key.clone(): value }] }));
        prop_assert_eq!(&got["nested"][0][&key], "***");
    }

    #[test]
    fn a_sanitized_value_stays_bounded(value in strategies::json()) {
        fn check(value: &Value) -> bool {
            match value {
                Value::String(s) => s.chars().count() <= 503,
                Value::Array(items) => items.len() <= 11 && items.iter().all(check),
                Value::Object(map) => map.values().all(check),
                _ => true,
            }
        }
        prop_assert!(check(&sanitize(&value)));
    }
}
