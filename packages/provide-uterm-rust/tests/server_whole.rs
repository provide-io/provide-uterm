// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One session's whole life on one server with every group of routes: created,
//! attached to, typed into, taken over, read back and deleted.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use provide_uterm::audit::{verify_audit_log, ExpectedHead};
use provide_uterm::controlplane::memory::MemoryEngine;
use provide_uterm::controlplane::{Config, Engine};
use provide_uterm::recording::{LocalFileStore, Store};
use provide_uterm::sessionlogger::{Options, SessionLogger};
use serde_json::{json, Value};
use server_support::TestServer;
use server_ws_kit::{browser, eventually, hub, worker, Setup};

const ID: &str = "whole";

/// Calls the server as an admin and expects it to do what it is asked.
async fn call(server: &TestServer, method: &str, path: &str, body: Option<Value>) -> Value {
    let admin = &server.tokens.admin;
    let reply = server.send(method, path, admin, body.as_ref()).await;
    assert_eq!(reply.status, 200, "{method} {path}: {}", reply.body);
    reply.json()
}

#[tokio::test]
async fn a_session_from_creation_to_deletion() {
    let root = tempfile::tempdir().unwrap();
    let chain = root.path().join("audit.jsonl");
    let store: Arc<dyn Store> = Arc::new(LocalFileStore::new(root.path().join("recordings")));
    let engine = Arc::new(MemoryEngine::new(Config::default()));
    let (served, plane) = (Arc::clone(&store), Arc::<MemoryEngine>::clone(&engine));
    let setup = Setup::new().config(|config| {
        config.audit.chain_enabled = true;
        config.audit.chain_file = Some(chain.display().to_string());
    });
    let server = setup
        .build(|builder| builder.recording(served).control_plane(plane))
        .start()
        .await;
    let session = format!("/api/sessions/{ID}");

    // Created, and there for whoever asks.
    let wanted = json!({"session_id": ID, "connector_type": "shell", "input_mode": "open"});
    call(&server, "POST", "/api/sessions", Some(wanted)).await;
    assert_eq!(call(&server, "GET", &session, None).await["session_id"], ID);

    // A worker, whose side of the session is recorded, and a browser.
    let recorder = SessionLogger::new(store, Options::default()).unwrap();
    recorder.start(ID).await.unwrap();
    let mut worker = worker(&server, ID).await;
    let hello = json!({"type": "worker_hello", "input_mode": "open"});
    worker.send(hello).await;
    eventually("open mode", || hub(&server).is_input_open_mode(ID)).await;
    let (mut browser, _) = browser(&server, ID, &server.tokens.admin).await;

    // Input goes one way, output the other.
    browser.send(json!({"type": "input", "data": "ls\r"})).await;
    assert_eq!(worker.until("term").await["data"], "ls\r");
    recorder.log_send("ls\r").await.unwrap();
    worker.raw("README.md\r\n").await;
    assert_eq!(browser.until("term").await["data"], "README.md\r\n");

    // Taken over: the lease types, the browser does not.
    let mode = format!("/worker/{ID}/input_mode");
    let exclusive = json!({"input_mode": "hijack"});
    call(&server, "POST", &mode, Some(exclusive)).await;
    let lease = format!("/worker/{ID}/hijack");
    let taken = json!({"owner": "robot", "lease_s": 60});
    let taken = call(&server, "POST", &format!("{lease}/acquire"), Some(taken)).await;
    let lease = format!("{lease}/{}", taken["hijack_id"].as_str().unwrap());
    worker.action("pause").await;
    browser.send(json!({"type": "input", "data": "no\r"})).await;
    // Dropped without a word; the worker's next input is the lease's.
    browser.heard().await;
    let keys = json!({"keys": "whoami\r"});
    call(&server, "POST", &format!("{lease}/send"), Some(keys)).await;
    assert_eq!(worker.until("term").await["data"], "whoami\r");
    recorder.log_send("whoami\r").await.unwrap();
    call(&server, "POST", &format!("{lease}/release"), None).await;
    worker.action("resume").await;
    let open = json!({"input_mode": "open"});
    call(&server, "POST", &mode, Some(open)).await;
    browser
        .send(json!({"type": "input", "data": "pwd\r"}))
        .await;
    assert_eq!(worker.until("term").await["data"], "pwd\r");

    // Read back.
    recorder.stop().await.unwrap();
    let meta = call(&server, "GET", &format!("{session}/recording"), None).await;
    assert_eq!(meta["exists"], true, "{meta}");
    let entries = call(
        &server,
        "GET",
        &format!("{session}/recording/entries"),
        None,
    )
    .await;
    let entries = entries.to_string();
    assert!(
        entries.contains("ls") && entries.contains("whoami"),
        "{entries}"
    );
    assert!(
        !entries.contains("pwd"),
        "recorded after the end: {entries}"
    );

    // Gone.
    let note = json!({"label": "done"});
    call(&server, "POST", &format!("{session}/annotate"), Some(note)).await;
    call(&server, "DELETE", &session, None).await;
    let gone = server.get(&session, &server.tokens.admin).await;
    assert_eq!(gone.status, 404, "{}", gone.body);
    browser.close().await;
    worker.close().await;
    server.stop().await;

    // And all of it on the record.
    let head = engine.audit_head().unwrap().unwrap();
    let head = ExpectedHead {
        seq: head.seq.into(),
        hash: head.record_hash,
    };
    let verdict = verify_audit_log(&chain, Some(&head)).unwrap();
    assert!(verdict.ok, "{verdict:?}");
    let records = std::fs::read_to_string(&chain).unwrap();
    let actions: Vec<Value> = records
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["action"].clone())
        .collect();
    let expected = ["session.create", "session.annotate", "session.delete"];
    assert_eq!(actions, expected);
}
