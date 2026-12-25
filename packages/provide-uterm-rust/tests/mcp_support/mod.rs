// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An HTTP server on an ephemeral port that answers to script and records
//! what it was asked, in the shape of `mcp_python_golden.json`.

// Reason: each test binary uses a part of this module.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use provide_uterm::client::Url;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// One request: what the golden holds, and its headers in lower case.
#[derive(Clone)]
pub(crate) struct Seen {
    pub(crate) request: Value,
    pub(crate) headers: Vec<String>,
}

#[derive(Default)]
struct State {
    /// `None` leaves a request unanswered.
    answer: Option<(u16, String)>,
    location: Option<String>,
    seen: Vec<Seen>,
}

#[derive(Clone)]
pub(crate) struct Backend {
    pub(crate) url: String,
    state: Arc<Mutex<State>>,
}

impl Backend {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, shared.clone()));
            }
        });
        Self { url, state }
    }

    pub(crate) fn answer(&self, status: u16, body: &Value) {
        self.state.lock().unwrap().answer = Some((status, body.to_string()));
    }

    pub(crate) fn redirect(&self, location: &str) {
        let mut state = self.state.lock().unwrap();
        state.answer = Some((307, "{}".to_owned()));
        state.location = Some(location.to_owned());
    }

    /// The requests since the last call.
    pub(crate) fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut self.state.lock().unwrap().seen)
    }
}

async fn serve(stream: TcpStream, state: Arc<Mutex<State>>) {
    let mut stream = BufReader::new(stream);
    loop {
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            match line.trim_end() {
                "" => break,
                line => head.push(line.to_owned()),
            }
        }
        let mut first = head[0].split(' ');
        let (method, target) = (first.next().unwrap(), first.next().unwrap());
        let headers: Vec<String> = head[1..].iter().map(|h| h.to_lowercase()).collect();
        let length = headers
            .iter()
            .find_map(|header| header.strip_prefix("content-length: "))
            .map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        let url = Url::parse(&format!("http://test{target}")).unwrap();
        let query: Vec<_> = url.query_pairs().into_owned().collect();
        let request = json!({
            "method": method,
            "path": url.path(),
            "query": query,
            "body": serde_json::from_slice::<Value>(&body).ok(),
        });
        let (answer, location) = {
            let mut state = state.lock().unwrap();
            state.seen.push(Seen { request, headers });
            (state.answer.clone(), state.location.clone())
        };
        let Some((status, body)) = answer else {
            std::future::pending::<()>().await;
            return;
        };
        let location = location.map_or(String::new(), |to| format!("location: {to}\r\n"));
        let response = format!(
            "HTTP/1.1 {status} Scripted\r\ncontent-type: application/json\r\n{location}content-length: {}\r\n\r\n{body}",
            body.len()
        );
        if stream.write_all(response.as_bytes()).await.is_err() {
            return;
        }
    }
}
