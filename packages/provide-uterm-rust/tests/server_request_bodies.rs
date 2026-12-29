// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What every route that takes a body makes of one that is not what it should
//! be, as the reference answers it (its corpus `requestbodies`).

#![cfg(test)]

mod server_support;
mod server_tenants_kit;

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt as _;
use provide_uterm::capturestate::{CaptureRecord, CaptureStateStore};
use provide_uterm::graphical::InMemoryRegistry;
use provide_uterm::gui::MemoryGraphicalSession;
use provide_uterm::hub::{new_real_clock, SocketError, WorkerConn, WorkerSocket};
use provide_uterm::serverauth::ApiKeyStore;
use serde_json::{json, Value};
use server_support::{golden, token, within};
use server_tenants_kit::{place_with, rows, session, Place};
use tower::ServiceExt as _;

const JSON: &str = "application/json";
const ENDED: &str = "pam-bob-capture-4-10";

struct Silent;

#[async_trait]
impl WorkerSocket for Silent {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

/// A server like the one each row of the corpus was asked of.
async fn start() -> Place {
    let described = json!({"session_id": "s1", "tenant_id": "acme"});
    let place = place_with(
        &json!({"sessions": [described]}),
        |config| config.auth.api_keys_enabled = true,
        |builder, home| {
            let kept =
                CaptureStateStore::new(home.path().join("ended"), false, 7, 100, new_real_clock());
            kept.end_record(&CaptureRecord {
                definition: session(
                    &json!({"session_id": ENDED, "tenant_id": "acme", "owner": "bob"}),
                    &json!({
                        "connector_type": "pty_capture", "visibility": "public",
                        "connector_config": {"socket_path": "/run/uterm-capture/s.sock"},
                    }),
                ),
                recording_instance: "i".to_owned(),
                screen: Some("x".to_owned()),
                cols: 80,
                rows: 25,
                scrollback: Vec::new(),
                saved_at: new_real_clock().wall(),
                ended_at: None,
                ignored_keys: Vec::new(),
            });
            builder
                .capture_state(Arc::new(kept))
                .api_keys(Arc::new(ApiKeyStore::new(new_real_clock())))
                .graphical(Arc::new(InMemoryRegistry::new()))
        },
    )
    .await;
    let hub = &place.server.server.state().hub;
    let worker = WorkerConn::new(Silent);
    hub.register_worker("s1", &worker, false).await.unwrap();
    let end = hub.registry().session_end("s1");
    let console = Arc::new(MemoryGraphicalSession::new(80, 60));
    assert!(hub.registry().attach_console("s1", console, &end).is_ok());
    place
}

/// The status, and what the answer says if that is one text.
async fn send(
    place: &Place,
    method: &str,
    path: &str,
    body: Option<Vec<u8>>,
    kind: Option<&str>,
) -> (u16, Value) {
    let admin = token("alice", "admin", json!({"tenant_id": "acme"}));
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {admin}"));
    if let Some(kind) = kind {
        request = request.header("content-type", kind);
    }
    let body = body.map_or_else(Body::empty, Body::from);
    let handler = place.server.server.handler();
    let answer = within(handler.oneshot(request.body(body).unwrap()))
        .await
        .unwrap();
    let status = answer.status().as_u16();
    let whole = within(answer.into_body().collect())
        .await
        .unwrap()
        .to_bytes();
    (status, serde_json::from_slice(&whole).unwrap_or_default())
}

async fn made(place: &Place, path: &str, body: Value, key: &str) -> String {
    let (status, said) = send(
        place,
        "POST",
        path,
        Some(body.to_string().into()),
        Some(JSON),
    )
    .await;
    assert!(matches!(status, 200 | 201), "{path} {status} {said}");
    said[key].as_str().unwrap().to_owned()
}

/// Asks a server of its own, once what the path names has been made there.
async fn answer(row: &Value, body: Option<Vec<u8>>, kind: Option<&str>) -> (u16, Value) {
    let place = start().await;
    let mut path = row["path"].as_str().unwrap().to_owned();
    let shell = json!({"name": "p", "connector_type": "shell"});
    let group = json!({"name": "g", "worker_ids": ["s1"]});
    let target = json!({"display_name": "t", "endpoint": "192.0.2.1:5900"});
    for (name, door, good, key) in [
        ("{profile}", "/api/profiles", shell, "profile_id"),
        ("{group}", "/api/fanout/groups", group, "group_id"),
        ("{target}", "/api/graphical-targets", target, "target_id"),
        (
            "{lease}",
            "/worker/s1/hijack/acquire",
            json!({}),
            "hijack_id",
        ),
    ] {
        if path.contains(name) {
            path = path.replace(name, &made(&place, door, good, key).await);
        }
    }
    let method = row["method"].as_str().unwrap();
    let (status, said) = send(&place, method, &path, body, kind).await;
    let detail = said.get("detail").or_else(|| said.get("error"));
    let detail = detail.filter(|detail| detail.is_string()).cloned();
    place.server.stop().await;
    (status, detail.unwrap_or_default())
}

#[tokio::test]
async fn every_route_judges_every_body_as_the_reference() {
    let corpus = golden("requestbodies");
    let (bodies, routes) = (rows(&corpus["bodies"]), rows(&corpus["routes"]));
    assert_eq!((bodies.len(), routes.len()), (19, 31));
    let mut differ = Vec::new();
    for route in routes {
        for (at, sent) in bodies.iter().enumerate() {
            let body = sent["body"].as_str().map(|body| match body {
                "@good" => route["good"].to_string().into_bytes(),
                body => hex::decode(body).unwrap(),
            });
            let (status, detail) = answer(route, body, sent["type"].as_str()).await;
            if route["statuses"][at] != status || route["details"][at] != detail {
                differ.push(format!(
                    "{} {} {}: {status} {detail} for {} {}",
                    route["method"],
                    route["path"],
                    sent["name"],
                    route["statuses"][at],
                    route["details"][at],
                ));
            }
        }
    }
    assert!(differ.is_empty(), "{}\n{}", differ.len(), differ.join("\n"));
}

/// The rows of a section whose requests are all JSON objects.
async fn asked(rows: &[Value], body: impl Fn(&Value) -> Value) {
    let mut differ = Vec::new();
    for row in rows {
        let body = body(row).to_string().into_bytes();
        let (status, detail) = answer(row, Some(body), Some(JSON)).await;
        if row["status"] != status || row["detail"] != detail {
            differ.push(format!("{status} {detail} for {row}"));
        }
    }
    assert!(differ.is_empty(), "{}\n{}", differ.len(), differ.join("\n"));
}

#[tokio::test]
async fn what_a_route_needs_has_to_be_there() {
    let corpus = golden("requestbodies");
    let needed = rows(&corpus["needed"]);
    assert_eq!(needed.len(), 11);
    asked(needed, |row| row["body"].clone()).await;
}

#[tokio::test]
async fn a_value_out_of_its_range_is_refused() {
    let corpus = golden("requestbodies");
    let limits = rows(&corpus["limits"]);
    assert_eq!(limits.len(), 92);
    asked(limits, |row| {
        let mut body = row["others"].clone();
        body[row["field"].as_str().unwrap()] = if let Some(value) = row.get("value") {
            value.clone()
        } else {
            let count = usize::try_from(row["count"].as_u64().unwrap()).unwrap();
            row["of"].as_str().unwrap().repeat(count).into()
        };
        body
    })
    .await;
}

/// A field that takes one of a few words takes the word itself: no blanks
/// around it, no other case.
#[tokio::test]
async fn only_the_word_itself_is_taken() {
    let connect = ("POST", "/api/connect");
    let create = ("POST", "/api/sessions");
    let patch = ("PATCH", "/api/sessions/s1");
    let profile = ("POST", "/api/profiles");
    for ((method, path), others, field, word) in [
        (connect, json!({}), "connector_type", "shell"),
        (
            connect,
            json!({"connector_type": "shell"}),
            "input_mode",
            "open",
        ),
        (
            create,
            json!({"session_id": "s2"}),
            "connector_type",
            "shell",
        ),
        (create, json!({"session_id": "s2"}), "input_mode", "open"),
        (create, json!({"session_id": "s2"}), "visibility", "private"),
        (patch, json!({}), "input_mode", "open"),
        (patch, json!({}), "visibility", "private"),
        (
            ("POST", "/api/sessions/s1/mode"),
            json!({}),
            "input_mode",
            "open",
        ),
        (
            ("POST", "/worker/s1/input_mode"),
            json!({}),
            "input_mode",
            "open",
        ),
        (profile, json!({"name": "p"}), "connector_type", "ssh"),
        (
            profile,
            json!({"name": "p", "connector_type": "ssh"}),
            "visibility",
            "private",
        ),
        (
            ("POST", "/api/graphical-targets"),
            json!({"display_name": "vm", "protocol": "rfb", "endpoint": "vm.example:5900"}),
            "protocol",
            "rfb",
        ),
    ] {
        let row = json!({"method": method, "path": path});
        let said = async |said: &str| {
            let mut body = others.clone();
            body[field] = said.into();
            let body = body.to_string().into_bytes();
            answer(&row, Some(body), Some(JSON)).await
        };
        for near in [format!(" {word}"), format!("{word}\n"), word.to_uppercase()] {
            let (status, detail) = said(&near).await;
            assert!([400, 422].contains(&status), "{path} {near:?} {detail}");
        }
        let (status, detail) = said(word).await;
        assert!(![400, 422].contains(&status), "{path} {word} {detail}");
    }
}

#[tokio::test]
async fn a_key_names_its_roles_exactly() {
    let row = json!({"method": "POST", "path": "/api/keys"});
    for scope in [" admin", "admin\n", "ADMIN", "", "admin"] {
        let body = json!({"name": "k", "scopes": ["viewer", scope]});
        let answer = answer(&row, Some(body.to_string().into_bytes()), Some(JSON)).await;
        if scope == "admin" {
            assert_eq!(answer.0, 200);
        } else {
            let said = format!("invalid role scopes: {scope} (allowed: admin, operator, viewer)");
            assert_eq!(answer, (422, said.into()));
        }
    }
}

/// There is no fixed set of these; only the word itself opens the page for HTTP.
#[tokio::test]
async fn the_kind_of_a_tunnel_is_kept_as_it_was_said() {
    let place = start().await;
    for kind in [" http", "http"] {
        let body = json!({"tunnel_type": kind});
        let kept = made(&place, "/api/tunnels", body, "tunnel_type").await;
        assert_eq!(kept, kind);
    }
}
