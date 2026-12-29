// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tamper-evident audit log of a running server: every group of routes
//! writes to it, and what they write verifies here and in the reference.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use provide_uterm::audit::{verify_audit_log, ExpectedHead};
use provide_uterm::controlplane::memory::MemoryEngine;
use provide_uterm::controlplane::{Config, Engine};
use serde_json::{json, Value};
use server_support::{config, golden, token, within, TestServer};
use tempfile::TempDir;

struct Audited {
    root: TempDir,
    engine: Arc<MemoryEngine>,
}

impl Audited {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            engine: Arc::new(MemoryEngine::new(Config::default())),
        }
    }

    fn path(&self) -> PathBuf {
        self.root.path().join("audit.jsonl")
    }

    async fn start(&self) -> TestServer {
        let mut config = config();
        config.audit.chain_enabled = true;
        config.audit.chain_file = Some(self.path().display().to_string());
        config.auth.api_keys_enabled = true;
        config.control_plane.reap_interval_s = 1;
        let engine: Arc<dyn Engine> = Arc::<MemoryEngine>::clone(&self.engine);
        TestServer::start_with(config, |builder| builder.control_plane(engine)).await
    }

    fn head(&self) -> Option<ExpectedHead> {
        let head = self.engine.audit_head().unwrap()?;
        Some(ExpectedHead {
            seq: head.seq.into(),
            hash: head.record_hash,
        })
    }

    fn records(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.path()).unwrap_or_default();
        let lines = text.lines().map(|line| serde_json::from_str(line).unwrap());
        lines.collect()
    }

    fn actions(&self) -> Vec<String> {
        let records = self.records();
        let actions = records.iter().map(|record| record["action"].as_str());
        actions.map(|action| action.unwrap().to_owned()).collect()
    }
}

/// Has something recorded by every group that records anything, and returns the
/// secret that came up.
async fn act(server: &TestServer) -> String {
    let admin = &server.tokens.admin;
    let call = |method: &'static str, path: String, body: Value| async move {
        let reply = server.send(method, &path, admin, Some(&body)).await;
        assert!(reply.status < 300, "{method} {path}: {}", reply.body);
        serde_json::from_str::<Value>(&reply.body).unwrap_or_default()
    };
    let sessions = "/api/sessions".to_owned();
    let session = json!({"session_id": "a1", "connector_type": "shell"});
    call("POST", sessions.clone(), session).await;
    let note = json!({"label": "na\u{ef}ve \u{1f600}", "description": "line\u{2028}break"});
    call("POST", format!("{sessions}/a1/annotate"), note).await;
    call("POST", format!("{sessions}/a1/viewers/revoke"), json!({})).await;
    let group = json!({"name": "g", "worker_ids": ["a1"]});
    call("POST", "/api/fanout/groups".to_owned(), group).await;
    // A key belongs to its maker's tenant.
    let member = token("admin1", "admin", json!({"tenant_id": "acme"}));
    let new = json!({"name": "ci", "scopes": ["viewer"]});
    let key = server.send("POST", "/api/keys", &member, Some(&new)).await;
    let key = key.json();
    let (secret, id) = (
        key["key"].as_str().unwrap(),
        key["key_id"].as_str().unwrap(),
    );
    call("DELETE", format!("/api/keys/{id}"), json!({})).await;
    let tunnel = call("POST", "/api/tunnels".to_owned(), json!({})).await;
    let tunnel = tunnel["tunnel_id"].as_str().unwrap();
    let tokens = format!("/api/tunnels/{tunnel}/tokens");
    call("DELETE", tokens, json!({})).await;
    call("DELETE", format!("{sessions}/a1"), json!({})).await;
    secret.to_owned()
}

const ACTIONS: [&str; 9] = [
    "session.create",
    "session.annotate",
    "session.viewers.revoke",
    "fanout.create_group",
    "api_key.create",
    "api_key.revoke",
    "tunnel.create",
    "tunnel.tokens.revoke",
    "session.delete",
];

#[tokio::test]
async fn every_group_writes_to_one_chain_that_outlives_the_server() {
    let audited = Audited::new();
    for round in 1..=2 {
        let server = audited.start().await;
        let secret = act(&server).await;
        server.stop().await;
        let text = std::fs::read_to_string(audited.path()).unwrap();
        assert!(!text.contains(&secret), "an API key was recorded");
        assert_eq!(audited.actions().len(), ACTIONS.len() * round);
        assert!(audited.actions().ends_with(&ACTIONS.map(str::to_owned)));
        // Stopping has the control plane remember the head.
        let head = audited.head();
        assert_eq!(
            head.as_ref().map(|head| head.seq),
            i128::try_from(ACTIONS.len() * round).ok()
        );
        let verdict = verify_audit_log(&audited.path(), head.as_ref()).unwrap();
        assert!(verdict.ok, "{verdict:?}");
    }
    let records = audited.records();
    let revoked = &records[2];
    assert_eq!(revoked["principal"], "admin1");
    assert_eq!(revoked["session_id"], "a1");
    assert_eq!(revoked["source_ip"], "127.0.0.1");
    // Numbers, as the reference records them.
    assert_eq!(revoked["detail"]["closed"], 0);
    assert!(revoked["detail"]["revoked_at"].is_f64());
}

#[tokio::test]
async fn the_head_is_remembered_while_the_server_runs() {
    let audited = Audited::new();
    let server = audited.start().await;
    act(&server).await;
    within(async {
        // It may be remembered in between as well.
        while audited.head().is_none_or(|head| head.seq != 9) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    server.stop().await;
}

/// A refused request changes nothing and is no event; a disk that takes no
/// more stops nobody from working.
#[tokio::test]
async fn only_what_was_done_is_recorded_and_recording_stops_nothing() {
    let audited = Audited::new();
    let server = audited.start().await;
    let body = json!({"session_id": "a1", "connector_type": "shell"});
    let viewer = token("nobody", "viewer", json!({}));
    let refused = server.send("POST", "/api/sessions", &viewer, Some(&body));
    assert_eq!(refused.await.status, 403);
    assert_eq!(audited.actions(), Vec::<String>::new());
    std::fs::create_dir(audited.path()).unwrap();
    act(&server).await;
    server.stop().await;
}

#[tokio::test]
async fn without_the_setting_there_is_no_file() {
    let audited = Audited::new();
    let mut config = config();
    config.auth.api_keys_enabled = true;
    config.audit.chain_file = Some(audited.path().display().to_string());
    let server = TestServer::start(config).await;
    act(&server).await;
    server.stop().await;
    assert!(!audited.path().exists());
}

const VERIFY: &str = "
import dataclasses, json, sys
from provide.uterm.server.audit_chain import verify_audit_log
head = (int(sys.argv[2]), sys.argv[3])
print(json.dumps(dataclasses.asdict(verify_audit_log(sys.argv[1], expected_head=head))))
";

/// The same log, read by the reference. Run it with `cargo test --test
/// server_audit_chain -- --ignored`.
#[tokio::test]
#[ignore = "runs the reference's verifier; needs uv"]
async fn the_reference_verifies_the_chain() {
    let audited = Audited::new();
    let server = audited.start().await;
    act(&server).await;
    server.stop().await;
    let head = audited.head().unwrap();
    // A home of its own: the reference may write to it. `uv` needs the real one.
    let home = tempfile::tempdir().unwrap();
    let isolated = ["HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .map(|name| format!("{name}={}", home.path().display()));
    let token_file = home.path().join("dev_token");
    let output = tokio::process::Command::new("uv")
        .args(["run", "--all-packages", "--all-extras", "env"])
        .args(isolated)
        .arg(format!("UTERM_DEV_TOKEN_PATH={}", token_file.display()))
        .args(["python", "-c", VERIFY])
        .arg(audited.path())
        .args([head.seq.to_string(), head.hash.clone()])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(600), output);
    let output = output.await.unwrap().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    let verdict: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(verdict["ok"], true, "{verdict}");
    assert_eq!(verdict["count"], ACTIONS.len());
    assert_eq!(verdict["head_hash"], head.hash.as_str());
}

/// Credentials are looked for before a command is cut: a cut could leave part
/// of one that no rule knows.
#[tokio::test]
async fn a_command_is_audited_without_its_credentials() {
    let audited = Audited::new();
    let server = audited.start().await;
    let admin = &server.tokens.admin;
    server.add_session("w1", None, "public");
    let group = json!({"name": "g", "worker_ids": ["w1"], "quiesce_ms": 1, "max_response_ms": 1});
    let made = server.send("POST", "/api/fanout/groups", admin, Some(&group));
    let id = made.await.json()["group_id"].as_str().unwrap().to_owned();
    let path = format!("/api/fanout/groups/{id}/send");
    let rows = golden("fanout_routes")["audit_commands"].clone();
    for row in rows.as_array().unwrap() {
        let body = json!({"data": row["data"]});
        let reply = server.send("POST", &path, admin, Some(&body)).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let record = audited.records().pop().unwrap();
        assert_eq!(record["action"], "fanout.send");
        assert_eq!(record["detail"]["command"], row["command"]);
    }
    server.stop().await;
}

/// The way it is sent makes no difference to what is written down.
#[tokio::test]
async fn a_command_over_a_socket_is_audited_like_one_over_rest() {
    let row = &golden("fanout_routes")["audit_over_socket"];
    let wanted = row["records"].as_array().unwrap();
    assert_eq!(wanted.len(), 1);
    let audited = Audited::new();
    let server = audited.start().await;
    server.add_session("w1", None, "public");
    let who = wanted[0]["principal"].as_str().unwrap();
    let caller = token(who, "admin", json!({}));
    let group = json!({"name": "g", "worker_ids": ["w1"], "quiesce_ms": 1, "max_response_ms": 1});
    let made = server.send("POST", "/api/fanout/groups", &caller, Some(&group));
    let id = made.await.json()["group_id"].clone();
    let before = audited.records().len();
    let (mut browser, _) = server_ws_kit::browser(&server, "w1", &caller).await;
    let send = json!({"type": "fanout_send", "group_id": id, "data": row["data"]});
    browser.send(send).await;
    let result = browser.until("fanout_result").await;
    let records = audited.records().split_off(before);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["action"], wanted[0]["event"]);
    assert_eq!(records[0]["principal"], who);
    let detail = json!({
        "command": wanted[0]["detail"]["command"], "group_id": id, "send_id": result["send_id"],
    });
    assert_eq!(records[0]["detail"], detail);
    assert_eq!(records[0]["source_ip"], "127.0.0.1");
    server.stop().await;
}

/// Who gives a session to whom is written down, whatever else the request says.
#[tokio::test]
async fn a_new_owner_is_audited_as_in_the_reference() {
    let rows = golden("reports")["owner_changes"].clone();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 7);
    let audited = Audited::new();
    let server = audited.start().await;
    let root = token("root", "admin", json!({}));
    for row in rows {
        server.add_session("s1", Some("ada"), "public");
        let before = audited.records().len();
        let reply = server.send("PATCH", "/api/sessions/s1", &root, Some(&row["body"]));
        let reply = reply.await;
        assert_eq!(reply.status, row["status"], "{row}: {}", reply.body);
        let records = audited.records().split_off(before).into_iter();
        let names = [
            "action",
            "detail",
            "principal",
            "tenant_id",
            "session_id",
            "session_tenant_id",
        ];
        let records = records.map(|record| {
            let fields = names.map(|name| (name.to_owned(), record[name].clone()));
            Value::Object(fields.into_iter().collect())
        });
        assert_eq!(records.collect::<Value>(), row["records"], "{row}");
    }
    server.stop().await;
}
