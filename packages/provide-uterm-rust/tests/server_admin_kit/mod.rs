// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An HTTP receiver, and a resolver that answers from a table, for the
//! `server_admin` tests.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Router;
use provide_uterm::hub::{ManualClock, SharedClock};
use provide_uterm::serverauth::{build_webhook_signature, Resolver};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// A request the receiver got.
#[derive(Debug, Clone)]
pub struct Received {
    pub method: String,
    /// Path and query.
    pub target: String,
    pub headers: HeaderMap,
    pub body: String,
}

impl Received {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

type Answer = Arc<dyn Fn(&Received) -> Response + Send + Sync>;

/// An HTTP server on an ephemeral port that notes what it is sent.
pub struct Receiver {
    pub port: u16,
    requests: mpsc::UnboundedReceiver<Received>,
    task: JoinHandle<()>,
}

pub fn status(status: u16) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap()
}

impl Receiver {
    /// A receiver that answers with `answer`.
    pub async fn start(answer: impl Fn(&Received) -> Response + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (note, requests) = mpsc::unbounded_channel();
        let answer: Answer = Arc::new(answer);
        let router = Router::new().fallback(move |request: Request| {
            let (note, answer) = (note.clone(), Arc::clone(&answer));
            async move {
                let (parts, body) = request.into_parts();
                let body = to_bytes(body, usize::MAX).await.unwrap();
                let received = Received {
                    method: parts.method.to_string(),
                    target: parts.uri.to_string(),
                    headers: parts.headers,
                    body: String::from_utf8(body.to_vec()).unwrap(),
                };
                let response = answer(&received);
                let _ = note.send(received);
                response
            }
        });
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            port,
            requests,
            task,
        }
    }

    /// `http://127.0.0.1:port` and `path`.
    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// The next request.
    pub async fn next(&mut self) -> Received {
        let next = tokio::time::timeout(super::server_support::WAIT, self.requests.recv());
        next.await.unwrap().unwrap()
    }

    /// Whether everything that came was already taken.
    pub fn is_quiet(&mut self) -> bool {
        self.waiting().is_none()
    }

    /// The next request, if it has come already.
    pub fn waiting(&mut self) -> Option<Received> {
        self.requests.try_recv().ok()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Names and their addresses, which may change.
#[derive(Default)]
pub struct Names(Mutex<HashMap<String, Vec<IpAddr>>>);

impl Names {
    pub fn of(names: &[(&str, &[&str])]) -> Arc<Self> {
        let table = Arc::new(Self::default());
        for (name, addresses) in names {
            table.set(name, addresses);
        }
        table
    }

    pub fn set(&self, name: &str, addresses: &[&str]) {
        let addresses = addresses.iter().map(|ip| ip.parse().unwrap()).collect();
        self.0.lock().unwrap().insert(name.to_owned(), addresses);
    }
}

#[async_trait]
impl Resolver for Names {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        let found = self.0.lock().unwrap().get(host).cloned();
        found.ok_or_else(|| io::Error::other("no such name"))
    }
}

/// A manual clock and the same one as the server takes it.
pub fn clock(wall: f64) -> (Arc<ManualClock>, SharedClock) {
    let clock = Arc::new(ManualClock::new(wall));
    let shared: SharedClock = clock.clone();
    (clock, shared)
}

/// Waits until `done`, giving other tasks their turn.
pub async fn until(done: impl Fn() -> bool) {
    let waited = async {
        while !done() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(super::server_support::WAIT, waited)
        .await
        .unwrap();
}

/// An answer its service signed just now.
pub fn signed_by(secret: &str, status: u16, body: String) -> Response {
    let now = std::time::SystemTime::now();
    let now = now.duration_since(std::time::UNIX_EPOCH).unwrap();
    let timestamp = now.as_secs().to_string();
    let signature = build_webhook_signature(secret, body.as_bytes(), &timestamp);
    Response::builder()
        .status(status)
        .header("x-uterm-timestamp", timestamp)
        .header("x-uterm-signature", signature)
        .body(body.into())
        .unwrap()
}
