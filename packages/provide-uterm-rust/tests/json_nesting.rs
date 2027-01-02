// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What each place that takes JSON makes of how deep it nests: the reference's
//! `jsonnesting` corpus. The doors nobody outside the crate can knock at are
//! asked beside their code.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_admin_kit;
mod server_support;

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac as _};
use provide_uterm::capturestate::{CaptureRecord, RecordKind};
use provide_uterm::controlchannel::Decoder;
use provide_uterm::hub::new_real_clock;
use provide_uterm::manager::{AgentSpawnPolicyGate as _, WebhookSpawnPolicyGate};
use provide_uterm::pty::parse_event;
use provide_uterm::recording::{LocalFileStore, Query, Store as _};
use provide_uterm::serverauth::{
    AuthRequest, AuthorizationProvider as _, Egress, IdentityProvider as _, LocalIdentityProvider,
    Principal, Role, SystemResolver, WebhookAuthorizationProvider, WebhookAuthzOptions,
    WebhookIdentityProvider, WebhookIdpOptions,
};
use provide_uterm::serverconfig::{AuthConfig, Secret};
use provide_uterm::shell::parse_cast;
use provide_uterm::tunnelclient::decode_control;
use serde_json::{json, Map, Value};
use server_admin_kit::{signed_by, Names, Receiver};
use server_support::{config, golden, TestServer};
use sha2::Sha256;

const HOOK_SECRET: &str = "nesting-hook-secret"; // pragma: allowlist secret

fn control_frame(text: &str) -> Value {
    let framed = format!("\x10\x02{:08x}:{text}", text.len());
    match Decoder::default().feed(&framed) {
        Ok(frames) => json!({"frames": frames.len()}),
        Err(error) => json!({"error": error.to_string()}),
    }
}

fn tunnel_control(text: &str) -> Value {
    match decode_control(text.as_bytes()) {
        Ok(message) => json!({"type": message["type"]}),
        Err(error) => json!({"error": error.to_string()}),
    }
}

fn capture_record(text: &str) -> Value {
    let error = CaptureRecord::parse(text.as_bytes(), "s1", RecordKind::Live);
    json!({"error": error.unwrap_err().to_string()})
}

fn pam_notify_line(text: &str) -> Value {
    json!(parse_event(text.as_bytes()).map(|event| event.username))
}

fn recording(text: &str) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let store = LocalFileStore::new(directory.path());
    store.start_session("s1", &Map::new()).unwrap();
    store.end_session("s1").unwrap();
    let file = std::fs::read_dir(directory.path()).unwrap().next().unwrap();
    std::fs::write(file.unwrap().path(), text).unwrap();
    let entries = store.get_entries("s1", &Query::default()).unwrap();
    entries.iter().map(|entry| entry["event"].clone()).collect()
}

fn cast(text: &str) -> Value {
    match parse_cast(text, 10.0) {
        Ok(frames) => json!({"frames": frames}),
        Err(error) => {
            let error = error.to_string();
            json!({"error": error.split(':').next()})
        }
    }
}

/// Who a token of this `header` and these `claims` is from.
async fn subject(header: &str, claims: &str, secret: &str) -> Value {
    let encode = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
    let signed = format!(
        "{}.{}",
        encode(header.as_bytes()),
        encode(claims.as_bytes())
    );
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signed.as_bytes());
    let token = format!("{signed}.{}", encode(&mac.finalize().into_bytes()));
    let auth = AuthConfig {
        mode: "jwt".to_owned(),
        jwt_public_key_pem: Some(Secret::from(secret)),
        jwt_algorithms: vec!["HS256".to_owned()],
        ..AuthConfig::default()
    };
    let egress = Egress::direct(Arc::new(SystemResolver));
    let provider = LocalIdentityProvider::new(auth, None, egress, new_real_clock(), None);
    let caller = provider.principal_from_jwt(&token).await;
    json!(caller.ok().map(|caller| caller.subject_id))
}

fn hook_egress() -> Egress {
    Egress::direct(Names::of(&[("hook.example", &["127.0.0.1"])]))
}

/// What the webhook of `door` is taken to say when it answers `text`, signed.
async fn webhook(door: &str, text: &str) -> Value {
    let answer = text.to_owned();
    let hook = Receiver::start(move |_| signed_by(HOOK_SECRET, 200, answer.clone())).await;
    let url = hook.url("/hook").replace("127.0.0.1", "hook.example");
    let secret = || Some(Secret::from(HOOK_SECRET));
    match door {
        "identity_webhook" => {
            let options = WebhookIdpOptions {
                secret: secret(),
                ..WebhookIdpOptions::new(url)
            };
            let clock = new_real_clock();
            let hook = WebhookIdentityProvider::new(options, hook_egress(), clock, None);
            let caller = hook.authenticate(&AuthRequest::default()).await;
            json!(caller.ok().flatten().map(|caller| caller.subject_id))
        }
        "policy_webhook" => {
            let options = WebhookAuthzOptions {
                secret: secret(),
                ..WebhookAuthzOptions::new(url)
            };
            let hook = WebhookAuthorizationProvider::new(options, hook_egress(), new_real_clock());
            json!(
                hook.is_admin(&Principal::new("alice", [Role::Viewer]))
                    .await
            )
        }
        _ => {
            let hook = WebhookSpawnPolicyGate::new(&url, HOOK_SECRET, 2.0, hook_egress());
            json!(
                hook.unwrap()
                    .intercept_spawn("a1", "a.yaml", &Map::new())
                    .await
            )
        }
    }
}

/// The answer of the `door` of a row to `text`, or `None` if it is asked
/// elsewhere.
async fn ask(server: &TestServer, row: &Value, text: &str) -> Option<Value> {
    let field = |name: &str| row[name].as_str().unwrap();
    Some(match field("door") {
        "control_frame" => control_frame(text),
        "tunnel_control" => tunnel_control(text),
        "capture_record" => capture_record(text),
        "pam_notify_line" => pam_notify_line(text),
        "recording" => recording(text),
        "cast_header" | "cast_event" => cast(text),
        "token_header" => subject(text, field("claims"), field("secret")).await,
        "token_claims" => subject(field("header"), text, field("secret")).await,
        door @ ("identity_webhook" | "policy_webhook" | "spawn_policy_webhook") => {
            webhook(door, text).await
        }
        "body_session" | "body_input_mode" | "body_pam_event" => {
            let bearer = format!("Bearer {}", server.tokens.admin);
            let headers = [
                ("authorization", bearer.as_str()),
                ("content-type", "application/json"),
            ];
            let reply = server.raw(field("method"), field("path"), &headers, text);
            json!(reply.await.status)
        }
        _ => return None,
    })
}

#[tokio::test]
async fn one_level_too_many_is_answered_as_what_is_no_json() {
    let golden = golden("jsonnesting");
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let mut asked = BTreeMap::new();
    let mut differ = Vec::new();
    for row in golden["doors"].as_array().unwrap() {
        let lists = usize::try_from(row["lists"].as_u64().unwrap()).unwrap();
        let within = |lists: &str| {
            let end = |name: &str| row[name].as_str().unwrap();
            [end("before"), lists, end("after")].concat()
        };
        let nested = within(&("[".repeat(lists) + &"]".repeat(lists)));
        for (text, want) in [(nested, &row["result"]), (within("["), &row["malformed"])] {
            let Some(got) = ask(&server, row, &text).await else {
                continue;
            };
            *asked.entry(row["door"].as_str().unwrap()).or_insert(0) += 1;
            if got != *want {
                differ.push(format!("{} of {lists}: {got}, not {want}", row["door"]));
            }
        }
    }
    server.stop().await;
    assert!(differ.is_empty(), "{differ:#?}");
    assert_eq!(asked.len(), 15, "{asked:?}");
    assert!(asked.values().all(|count| *count == 6), "{asked:?}");
}
