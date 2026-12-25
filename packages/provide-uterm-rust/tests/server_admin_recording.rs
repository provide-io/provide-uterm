// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading recordings over HTTP, against what the reference was recorded to
//! answer (Go `server_recording_test.go`).

#![cfg(test)]

mod server_support;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use provide_uterm::recording::{
    Event, LocalFileStore, Meta, Query, RecordingError, Result as Stored, Store,
};
use provide_uterm::server::{RegistryError, ServerBuilder};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectorTypes, SessionDefinition, UtermServerConfig,
};
use serde_json::{json, Map, Value};
use server_support::{config, golden, token, Reply, TestServer};

fn session(id: &str, recording: bool) -> SessionDefinition {
    let document = json!({
        "session_id": id, "connector_type": "shell", "visibility": "public",
        "recording_enabled": recording,
    });
    let known = ConnectorTypes::default();
    SessionDefinition::from_value(&ConfigValue::from(&document), &known).unwrap()
}

fn config_for(directory: &Path) -> UtermServerConfig {
    let mut config = config();
    config.recording.directory = directory.to_owned();
    config
}

async fn start(directory: &Path) -> TestServer {
    let store = Arc::new(LocalFileStore::new(directory));
    let recorded = |builder: ServerBuilder| builder.recording(store);
    TestServer::start_with(config_for(directory), recorded).await
}

/// A header of an answer, with the boundary of its parts written as the
/// recording writes it.
fn mask(text: &str, boundary: Option<&str>) -> String {
    boundary.map_or_else(|| text.to_owned(), |b| text.replace(b, "<boundary>"))
}

fn check(probe: &Value, reply: &Reply) {
    let id = probe["id"].as_str().unwrap();
    assert_eq!(reply.status, probe["status"], "{id}: {}", reply.body);
    let kind = reply.header("content-type").unwrap_or_default();
    let boundary = kind.split_once("boundary=").map(|(_, boundary)| boundary);
    for (name, expected) in probe["headers"].as_object().unwrap() {
        let expected = expected.as_str().unwrap();
        let sent = reply.header(name).map(|value| mask(value, boundary));
        if expected == "<volatile>" {
            assert!(sent.is_some(), "{id}: {name}");
            continue;
        }
        assert_eq!(sent, Some(expected.to_owned()), "{id}: {name}");
    }
    match &probe["body"] {
        Value::String(text) => assert_eq!(&mask(&reply.body, boundary), text, "{id}"),
        expected => {
            let mut sent = reply.json();
            if expected["path"] == "<volatile>" {
                assert!(sent["path"].is_string(), "{id}");
                sent["path"] = "<volatile>".into();
            }
            assert_eq!(&sent, expected, "{id}");
            // The same bytes, too, unless a path was masked.
            if expected["path"].is_null() {
                let bytes = provide_uterm::pycompat::dumps(
                    expected,
                    &provide_uterm::pycompat::DumpsOptions::WIRE,
                );
                assert_eq!(reply.body, bytes, "{id}");
            }
        }
    }
}

#[tokio::test]
async fn probes_golden() {
    let golden = golden("serverrecording");
    let directory = tempfile::tempdir().unwrap();
    let lines = golden["fixture"].as_array().unwrap();
    let mut text = String::new();
    for line in lines {
        text.push_str(line.as_str().unwrap());
        text.push('\n');
    }
    let path = directory.path().join("recorded.jsonl");
    fs::write(&path, text).unwrap();
    let modified = Duration::from_nanos(golden["fixture_mtime_ns"].as_u64().unwrap());
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(UNIX_EPOCH + modified).unwrap();

    let server = start(directory.path()).await;
    server.registry.insert(session("recorded", true));
    server.registry.insert(session("unrecorded", false));
    let narrowed = token("n", "viewer", json!({"scope": "session.read"}));
    let whole = server
        .get(
            "/api/sessions/recorded/recording/download",
            &server.tokens.admin,
        )
        .await;

    let probes = golden["probes"].as_array().unwrap();
    for probe in probes {
        let text = |name: &str| probe[name].as_str().unwrap();
        let token = match text("auth") {
            "token" => &server.tokens.admin,
            "viewer" => &server.tokens.viewer,
            "no_recording" => &narrowed,
            "none" => "",
            other => panic!("unknown caller {other}"),
        };
        let mut headers: Vec<(String, String)> = Vec::new();
        if !token.is_empty() {
            headers.push(("Authorization".to_owned(), format!("Bearer {token}")));
        }
        for (name, value) in probe["request_headers"].as_object().unwrap() {
            let value = match value.as_str().unwrap() {
                "<etag>" => whole.header("etag").unwrap(),
                "<last-modified>" => whole.header("last-modified").unwrap(),
                value => value,
            };
            headers.push((name.clone(), value.to_owned()));
        }
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let reply = server.raw(text("method"), text("path"), &headers, "").await;
        check(probe, &reply);
    }
    assert_eq!(probes.len(), 72);
    server.stop().await;
}

/// A store that says whatever it is told to.
#[derive(Clone)]
struct Says(Option<PathBuf>);

impl Store for Says {
    fn start_session(&self, _: &str, _: &Map<String, Value>) -> Stored<()> {
        Ok(())
    }
    fn append_events(&self, _: &str, _: &[Event]) -> Stored<()> {
        Ok(())
    }
    fn end_session(&self, _: &str) -> Stored<()> {
        Ok(())
    }
    fn recording_meta(&self, _: &str) -> Stored<Meta> {
        Err(RecordingError::Full("/private/disk"))
    }
    fn get_entries(&self, _: &str, _: &Query) -> Stored<Vec<Event>> {
        Err(RecordingError::Full("/private/disk"))
    }
    fn get_path(&self, _: &str) -> Stored<Option<PathBuf>> {
        Ok(self.0.clone())
    }
}

/// Go `TestRecordingDownloadPathConfinement` and
/// `TestRecordingPathAllowedBranches`.
#[tokio::test]
async fn nothing_outside_the_recordings_is_served() {
    let outside = tempfile::tempdir().unwrap();
    let inside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.jsonl");
    fs::write(&secret, "secret").unwrap();
    let mut paths = vec![
        secret.clone(),
        inside.path().join("missing.jsonl"),
        inside.path().join("../"),
        inside.path().to_owned(),
    ];
    #[cfg(unix)]
    {
        let link = inside.path().join("link.jsonl");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        paths.push(link);
    }
    let download = "/api/sessions/demo/recording/download";
    for path in paths {
        let says = Arc::new(Says(Some(path.clone())));
        let recorded = |builder: ServerBuilder| builder.recording(says);
        let server = TestServer::start_with(config_for(inside.path()), recorded).await;
        server.registry.insert(session("demo", true));
        let reply = server.get(download, &server.tokens.admin).await;
        assert_eq!(reply.status, 404, "{path:?}");
        assert_eq!(reply.json(), json!({"detail": "recording not available"}));
        server.stop().await;
    }
}

/// Python's `quote` decides how a name is written.
#[tokio::test]
async fn a_name_that_is_not_plain_is_quoted() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("x\u{e9}.jsonl");
    fs::write(&path, "{}\n").unwrap();
    let recorded = |builder: ServerBuilder| builder.recording(Arc::new(Says(Some(path))));
    let server = TestServer::start_with(config_for(directory.path()), recorded).await;
    server.registry.insert(session("demo", true));
    let path = "/api/sessions/demo/recording/download";
    let reply = server.get(path, &server.tokens.admin).await;
    assert_eq!((reply.status, reply.body.as_str()), (200, "{}\n"));
    assert_eq!(
        reply.header("content-disposition"),
        Some("attachment; filename*=utf-8''x%C3%A9.jsonl")
    );
    server.stop().await;
}

/// Go `TestRecordingStoreErrors500`, without the cause Go tells.
#[tokio::test]
async fn a_store_that_fails_is_a_500_that_says_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let recorded = |builder: ServerBuilder| builder.recording(Arc::new(Says(None)));
    let server = TestServer::start_with(config_for(directory.path()), recorded).await;
    server.registry.insert(session("demo", true));
    for path in ["recording", "recording/entries"] {
        let path = format!("/api/sessions/demo/{path}");
        let reply = server.get(&path, &server.tokens.admin).await;
        assert_eq!(reply.status, 500);
        assert_eq!(reply.json(), json!({"detail": "Internal Server Error"}));
    }
    server.stop().await;
}

/// What a session buffers is written out before anybody reads its recording:
/// also before a download, which the reference serves without its last seconds.
#[tokio::test]
async fn a_recording_is_flushed_before_it_is_read() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path()).await;
    server.registry.insert(session("s", true));
    let admin = &server.tokens.admin;
    let flushes = || {
        let calls = server.registry.calls();
        calls
            .iter()
            .filter(|call| *call == "flush_recording s")
            .count()
    };
    for (count, path) in ["", "/entries", "/download"].iter().enumerate() {
        assert_eq!(flushes(), count);
        let path = format!("/api/sessions/s/recording{path}");
        server.get(&path, admin).await;
        assert_eq!(flushes(), count + 1, "{path}");
    }
    // Not for somebody who may not read it.
    server.get("/api/sessions/s/recording", "").await;
    assert_eq!(flushes(), 3);
    // What could not be written is not passed over in silence.
    server
        .registry
        .fail_next(RegistryError::Internal("disk full".to_owned()));
    let reply = server.get("/api/sessions/s/recording/entries", admin).await;
    assert_eq!(reply.status, 500);
    assert!(!reply.body.contains("disk full"));
    server.stop().await;
}
