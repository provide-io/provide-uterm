// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A server that listens for PAM logins, for the tests of them.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::time::Duration;

use axum::Router;
use provide_uterm::server::SessionRegistry as _;
use provide_uterm::serverconfig::UtermServerConfig;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, UnixStream};

use super::server_support::{self, config, TestServer};

pub const EVENTS: &str = "/api/pam-events";

pub async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let wait = async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(server_support::WAIT, wait).await;
    assert!(done.is_ok(), "never: {what}");
}

/// A server that listens for logins in a directory of its own.
pub struct Host {
    pub server: TestServer,
    directory: TempDir,
}

impl Host {
    pub async fn start(change: impl FnOnce(&mut UtermServerConfig)) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config();
        let socket = directory.path().join("pam.sock");
        config.pam.notify_socket = Some(socket.to_str().unwrap().to_owned());
        config.pam.auto_session = true;
        config.pam.require_peer_uids = Some(vec![rustix::process::geteuid().as_raw()]);
        change(&mut config);
        let server = TestServer::start(config).await;
        until("the socket is there", || socket.exists()).await;
        Self { server, directory }
    }

    pub fn path(&self, name: &str) -> String {
        self.directory
            .path()
            .join(name)
            .to_str()
            .unwrap()
            .to_owned()
    }

    pub async fn tell(&self, event: Value) {
        let mut stream = UnixStream::connect(self.path("pam.sock")).await.unwrap();
        stream
            .write_all(event.to_string().as_bytes())
            .await
            .unwrap();
        stream.write_all(b"\n").await.unwrap();
        stream.shutdown().await.unwrap();
    }

    pub async fn called(&self, call: &str) {
        let calls = || self.server.registry.calls();
        until(call, || calls().iter().any(|one| one.starts_with(call))).await;
    }

    pub async fn session(&self, id: &str) -> Value {
        self.called(&format!("create {id}")).await;
        // The call is noted before it takes effect.
        let mut found = self.server.registry.definition(id).await;
        while found.is_none() {
            tokio::task::yield_now().await;
            found = self.server.registry.definition(id).await;
        }
        let found = found.unwrap();
        json!({
            "display_name": found.display_name,
            "connector_type": found.connector_type,
            "connector_config": serde_json::to_value(&found.connector_config.0).unwrap(),
            "input_mode": found.input_mode.as_str(),
            "auto_start": found.auto_start,
            "ephemeral": found.ephemeral,
            "tags": found.tags,
            "owner": found.owner,
            "visibility": found.visibility.as_str(),
        })
    }
}

pub fn login(event: &str) -> Value {
    json!({"event": event, "username": "ada", "tty": "/dev/pts/3", "pid": 4242, "mode": "notify"})
}
pub fn capture(pid: i64, socket: &str) -> Value {
    json!({
        "event": "open", "username": "ada", "tty": "/dev/pts/3", "pid": pid,
        "mode": "capture", "capture_socket": socket,
    })
}

/// A plain HTTP service on loopback.
pub async fn service(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}
