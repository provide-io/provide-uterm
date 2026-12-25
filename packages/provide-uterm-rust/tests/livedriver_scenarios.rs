// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The committed scenarios (`conformance/live/scenarios`) with this crate on
//! both sides. The harness compares the languages; this needs none of them. Go
//! `cli/livedriver_hijack_test.go` and `livedriver_autostart_test.go`.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use std::time::Duration;

use provide_uterm::cli::{wait_ready, HostedOptions, HostedServer};
use provide_uterm::livedriver::{run_scenario, ClientOptions, RunStatus, Scenario, ScenarioResult};
use provide_uterm::serverconfig::{load_server_config, LoadOptions, Secret};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(30);

/// A server with the default session, which is up.
struct Live {
    options: ClientOptions,
    stop: CancellationToken,
    serving: JoinHandle<()>,
    _home: tempfile::TempDir,
}

impl Live {
    async fn new() -> Self {
        let home = tempfile::tempdir().expect("a directory");
        let dir = home.path().display();
        let path = home.path().join("server.toml");
        let text = format!(
            "[server]\nhost = \"127.0.0.1\"\n[recording]\ndirectory = \"{dir}/recordings\"\n\
             [profiles]\ndirectory = \"{dir}/profiles\"\n"
        );
        std::fs::write(&path, text).expect("written");
        let config = load_server_config(Some(&path), &LoadOptions::default());
        let options = HostedOptions {
            port: Some(0),
            auth_mode: Some("dev_token".to_owned()),
            dev_token_path: Some(home.path().join("token")),
            ..HostedOptions::default()
        };
        let server = HostedServer::start(config.expect("a config"), options)
            .await
            .expect("started");
        let options = ClientOptions {
            base_url: server.base_url(),
            token: Secret::new(server.token().expect("a token").expose()),
        };
        let sessions = server.sessions().clone();
        let stop = CancellationToken::new();
        let stopped = stop.clone().cancelled_owned();
        let serving = tokio::spawn(async move { server.serve(stopped).await.expect("served") });
        let ready = tokio::time::timeout(WAIT, wait_ready(&sessions)).await;
        ready.expect("the default session is up");
        Self {
            options,
            stop,
            serving,
            _home: home,
        }
    }

    async fn close(self) {
        self.stop.cancel();
        let served = tokio::time::timeout(WAIT, self.serving).await;
        served.expect("in time").expect("no panic");
    }
}

/// What `path` of an expectation leads to.
fn observed<'a>(fields: &'a Value, path: &str) -> Option<&'a Value> {
    let mut segments = path.split('.');
    segments.try_fold(fields, |node, segment| match node {
        Value::Array(items) => items.get(segment.parse::<usize>().ok()?),
        node => node.get(segment),
    })
}

/// What `result` does not do of what the scenario expects. Of the kinds of
/// expectation only `equals` is read here, which nearly all are.
fn broken(scenario: &Value, result: &ScenarioResult) -> (usize, Vec<String>) {
    let mut broken = Vec::new();
    let mut held = 0;
    for expected in scenario["expect"].as_array().expect("expectations") {
        let Some(want) = expected.get("equals") else {
            continue;
        };
        let step = expected["step"].as_str().expect("a step");
        let path = expected["path"].as_str().expect("a path");
        // `flood.*` is any one of the times a step was repeated.
        let named = |id: &str| match step.strip_suffix('*') {
            Some(repeated) => id.starts_with(repeated),
            None => id == step,
        };
        let done = result.steps.iter().filter(|done| named(&done.id));
        let saw: Vec<_> = done
            .map(|done| {
                let fields = serde_json::to_value(&done.fields).expect("JSON");
                observed(&fields, path).cloned()
            })
            .collect();
        if saw.iter().any(|saw| saw.as_ref() == Some(want)) {
            held += 1;
        } else {
            broken.push(format!("{step} {path}: expected {want}, saw {saw:?}"));
        }
    }
    (held, broken)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_committed_scenarios_hold() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../conformance/live/scenarios"
    );
    let mut held = 0;
    for entry in std::fs::read_dir(dir).expect("scenarios") {
        let data = std::fs::read(entry.expect("an entry").path()).expect("a file");
        let scenario = Scenario::parse(&data).expect("a scenario");
        let live = Live::new().await;
        let result = run_scenario(&scenario, &live.options).await;
        live.close().await;
        let id = &scenario.id;
        assert_eq!(result.status, RunStatus::Completed, "{id}: {result:?}");
        let written = serde_json::from_slice(&data).expect("JSON");
        let (fine, broken) = broken(&written, &result);
        assert!(broken.is_empty(), "{id}: {broken:#?}");
        held += fine;
    }
    assert!(held >= 80, "{held} expectations read");
}

/// A session that is disconnected takes its worker with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnected_session_cannot_be_leased() {
    let live = Live::new().await;
    let run = |steps: Value| {
        let scenario = json!({"id": "t", "steps": steps}).to_string();
        Scenario::parse(scenario.as_bytes()).expect("a scenario")
    };
    let away = run(json!([
        {"id": "away", "action": "http_post", "path": "/api/sessions/provide-shell/disconnect"},
    ]));
    let result = run_scenario(&away, &live.options).await;
    assert_eq!(result.steps[0].fields.status, Some(200), "{result:?}");
    let lease = run(json!([
        {"id": "lease", "action": "hijack_acquire", "worker_id": "provide-shell"},
    ]));
    // Its socket closes in its own time.
    let refused = async {
        loop {
            let result = run_scenario(&lease, &live.options).await;
            let fields = &result.steps[0].fields;
            if fields.body["error"] == "No worker connected for this session." {
                break fields.status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let refused = tokio::time::timeout(WAIT, refused).await;
    assert_eq!(refused.expect("refused"), Some(409));
    live.close().await;
}
