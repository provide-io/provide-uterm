// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The operator's webhooks that the server asks by itself: discovery, the PAM
//! capture owner and relay, recording, and the
//! manager's spawn policy. Each connects only to the addresses
//! that were checked. The others are held to the same rows in
//! `src/serverauth/tests/route.rs`.

#![cfg(test)]
#![cfg(unix)]

mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use provide_uterm::manager::{AgentSpawnPolicyGate as _, WebhookSpawnPolicyGate};
use provide_uterm::recording::Store as _;
use provide_uterm::server::WebhookRecordingStore;
use provide_uterm::serverauth::{Egress, Resolver};
use provide_uterm::serverconfig::{CaptureOwner, PamMode, Secret};
use serde_json::{json, Value};
use server_admin_kit::{signed_by, until, Received, Receiver};
use server_support::golden;
use server_ws_kit::Setup;
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixStream;

const SECRET: &str = "owner-hook-secret-of-forty-characters-ok"; // pragma: allowlist secret

/// Finds the right addresses the first time and nothing after that: who asks
/// again to connect finds nobody.
struct Once {
    addresses: Vec<IpAddr>,
    asked: AtomicUsize,
}

#[async_trait]
impl Resolver for Once {
    async fn resolve(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        match self.asked.fetch_add(1, Ordering::SeqCst) {
            0 => Ok(self.addresses.clone()),
            _ => Err(io::Error::other("asked again")),
        }
    }
}

/// What the webhook of `kind` at `url` has asked by the time `done` returns.
async fn ask(kind: &str, url: String, egress: Egress, done: impl std::future::Future<Output = ()>) {
    if kind == "recording" {
        let store = WebhookRecordingStore::new(&url, None, 5.0, egress, None).unwrap();
        store.end_session("s").unwrap();
        done.await;
        return;
    }
    if kind == "spawn_policy" {
        let gate = WebhookSpawnPolicyGate::new(&url, "", 5.0, egress).unwrap();
        gate.intercept_spawn("a", "c", &serde_json::Map::new())
            .await;
        done.await;
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let socket = directory.path().join("pam.sock");
    let mut setup = Setup::new().build(move |builder| builder.egress(egress));
    match kind {
        "discovery" => {
            setup.config.governance.registry_webhook_url = Some(url);
            setup.config.governance.registry_webhook_interval_s = 3600.0;
        }
        "pam_owner" | "pam_relay" => {
            let pam = &mut setup.config.pam;
            pam.notify_socket = Some(socket.to_str().unwrap().to_owned());
            pam.require_peer_uids = Some(vec![rustix::process::geteuid().as_raw()]);
            pam.auto_session = true;
            if kind == "pam_relay" {
                pam.relay_url = Some(url);
                pam.relay_token = Some(Secret::from(SECRET));
            } else {
                pam.mode = PamMode::Capture;
                pam.capture_owner = CaptureOwner::Hook;
                pam.capture_owner_hook_url = Some(url);
                pam.capture_owner_hook_secret = Some(Secret::from(SECRET));
            }
        }
        other => panic!("no webhook {other}"),
    }
    let server = setup.start().await;
    if kind.starts_with("pam") {
        until(|| socket.exists()).await;
        let login = json!({
            "event": "open", "username": "ada", "tty": "/dev/pts/3", "pid": 4242,
            "mode": if kind == "pam_relay" { "notify" } else { "capture" },
            "capture_socket": directory.path().join("uterm-cap-4242.sock"),
        });
        let mut stream = UnixStream::connect(&socket).await.unwrap();
        let login = format!("{login}\n");
        stream.write_all(login.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }
    done.await;
    server.stop().await;
}

#[tokio::test]
async fn the_servers_own_webhooks_go_to_the_addresses_that_were_checked() {
    let corpus = golden("security_connectors");
    let rows = corpus["operator_webhooks"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for row in rows {
        let name = &row["name"];
        let holds = |list: &Value, ip: &str| list.as_array().unwrap().contains(&json!(ip));
        // As if this machine had the addresses. Nothing listens on `::1`.
        let resolved = row["resolved"].as_array().unwrap().iter();
        let addresses = resolved.map(|address| match address.as_str().unwrap() {
            "169.254.169.254" => "169.254.169.254".parse().unwrap(),
            ip if holds(&row["unreachable"], ip) => "::1".parse().unwrap(),
            _ => "127.0.0.1".parse().unwrap(),
        });
        let addresses: Vec<IpAddr> = addresses.collect();
        let is_refused = row["dials"].as_array().unwrap().is_empty();
        for kind in [
            "discovery",
            "pam_owner",
            "pam_relay",
            "recording",
            "spawn_policy",
        ] {
            // The reference does not list the relay, but holds it to the rule.
            assert!(kind == "pam_relay" || holds(&row["kinds"], kind));
            let answer = |_: &Received| signed_by(SECRET, 200, "{}".to_owned());
            let mut service = Receiver::start(answer).await;
            let resolver = Arc::new(Once {
                addresses: addresses.clone(),
                asked: AtomicUsize::new(0),
            });
            let url = format!("http://ops.example:{}/in", service.port);
            let egress = Egress::direct(Arc::<Once>::clone(&resolver));
            let asked = || resolver.asked.load(Ordering::SeqCst);
            let done = async {
                if is_refused {
                    until(|| asked() > 0).await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    assert!(service.is_quiet(), "{kind}: {name}");
                } else {
                    let heard = service.next().await;
                    let host = format!("ops.example:{}", service.port);
                    assert_eq!(heard.header("host"), Some(host.as_str()), "{kind}: {name}");
                    assert_eq!(asked(), 1, "{kind}: {name}");
                }
            };
            ask(kind, url, egress, done).await;
        }
    }
}
