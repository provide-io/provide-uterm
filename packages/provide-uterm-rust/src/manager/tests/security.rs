// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's security corpus: what an agent may be called, and which
//! process its manager may signal.

use std::sync::Mutex;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::json;

use super::children::command;
use super::*;
use crate::manager::process::SpawnError;
use crate::manager::{GroupSignal, ProcessHandle, WaitTimeout};

pub(super) fn document(name: &str) -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_platform_golden.json"
    );
    let mut golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    golden[name].take()
}

pub(super) fn section(name: &str, want: usize) -> Vec<Value> {
    let section = document(name);
    let rows = section.as_array().or(section["cases"].as_array());
    let rows = rows.unwrap().clone();
    assert_eq!(rows.len(), want, "{name}");
    rows
}

#[tokio::test]
async fn an_agent_id_is_neither_a_path_nor_an_option() {
    let fixture = Fixture::with(|_, options| options.spawn_command = command(&["sleep", "30"]));
    let config = fixture.dir.path().join("agent.yaml");
    std::fs::write(&config, "worker_type: default\n").unwrap();
    for row in section("agent_ids", 19) {
        let id = row["id"].as_str().unwrap();
        let spawned = fixture.spawn_agent(config.to_str().unwrap(), id).await;
        if row["accepted"] == true {
            spawned.unwrap();
        } else {
            let refused = matches!(spawned, Err(SpawnError::InvalidAgentId));
            assert!(refused, "{id:?}: {spawned:?}");
        }
    }
}

/// Pretends to be the process `pid`, and tells which signals it was sent.
struct Spawned {
    pid: i32,
    signalled: Arc<Mutex<Vec<Value>>>,
}

impl ProcessHandle for Spawned {
    fn pid(&self) -> i32 {
        self.pid
    }

    fn poll(&self) -> Option<i32> {
        None
    }

    fn wait_exit(&self, _: Duration) -> BoxFuture<'_, Result<(), WaitTimeout>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn signal_group(&self, signal: GroupSignal) -> std::io::Result<()> {
        let signal = match signal {
            GroupSignal::Terminate => "SIGTERM",
            GroupSignal::Kill => "SIGKILL",
        };
        lock(&self.signalled).push(json!({"pid": self.pid, "signal": signal}));
        Ok(())
    }
}

#[tokio::test]
async fn only_a_process_the_manager_started_is_signalled() {
    for row in section("agent_stop", 5) {
        let fixture = Fixture::new();
        let signalled = Arc::default();
        fixture.insert(AgentStatus {
            pid: row["reported_pid"].as_i64(),
            state: "running".to_owned(),
            ..AgentStatus::new("agent_001")
        });
        if let Some(pid) = row["spawned_pid"].as_i64() {
            let process = Spawned {
                pid: i32::try_from(pid).unwrap(),
                signalled: Arc::clone(&signalled),
            };
            let mut fleet = lock(&fixture.fleet);
            fleet
                .processes
                .insert("agent_001".to_owned(), Arc::new(process));
        }
        fixture.kill_agent("agent_001").await;
        assert_eq!(
            json!(*lock(&signalled)),
            row["signalled"],
            "{}",
            row["name"]
        );
        let state = lock(&fixture.fleet).agents["agent_001"].state.clone();
        assert_eq!(state, row["state"], "{}", row["name"]);
    }
}
