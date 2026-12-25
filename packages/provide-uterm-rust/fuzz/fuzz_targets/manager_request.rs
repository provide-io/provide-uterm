// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Requests to the whole manager API. No config directory is set, so none of
//! them can start a process.

#![no_main]

use std::sync::LazyLock;

use axum::body::Body;
use axum::http::Request;
use libfuzzer_sys::fuzz_target;
use provide_uterm::manager::{
    create_manager_app, Environment, ManagerApp, ManagerConfig, ManagerOptions,
};
use tokio::runtime::{Builder, Runtime};
use tower::ServiceExt;

const MAX_AGENTS: usize = 3;
const METHODS: [&str; 4] = ["GET", "POST", "DELETE", "OPTIONS"];
const PATHS: [&str; 18] = [
    "/agent/a/status",
    "/agent/a/register",
    "/agent/b/status",
    "/agent/a/events",
    "/agent/a/set-directive",
    "/agent/a/cancel-command",
    "/agent/a/pause",
    "/agent/a",
    "/agents",
    "/swarm/spawn-batch",
    "/swarm/desired",
    "/swarm/bust-respawn",
    "/swarm/spawn",
    "/swarm/status",
    "/swarm/prune",
    "/swarm/timeseries/recent",
    "/swarm/timeseries/summary",
    "/agent/",
];

static APP: LazyLock<(Runtime, ManagerApp)> = LazyLock::new(|| {
    let metrics = std::env::temp_dir().join("uterm-manager-fuzz");
    let config = ManagerConfig {
        max_agents: MAX_AGENTS,
        state_file: String::new(),
        timeseries_dir: metrics.display().to_string(),
        ..ManagerConfig::default()
    };
    let options = ManagerOptions {
        environment: Environment::Fixed(std::collections::BTreeMap::new()),
        ..ManagerOptions::default()
    };
    let runtime = Builder::new_current_thread().enable_all().build();
    let app = create_manager_app(config, options);
    (runtime.expect("a runtime"), app.expect("a manager"))
});

fuzz_target!(|requests: Vec<(u8, u8, &str, &[u8])>| {
    let (runtime, app) = &*APP;
    runtime.block_on(async {
        for (method, path, suffix, body) in requests {
            let method = METHODS[usize::from(method) % METHODS.len()];
            let path = PATHS[usize::from(path) % PATHS.len()];
            let request = Request::builder()
                .method(method)
                .uri(format!("{path}{suffix}"))
                .body(Body::from(body.to_vec()));
            let Ok(request) = request else { continue };
            let response = app.router.clone().oneshot(request).await;
            let status = response.expect("infallible").status();
            // 503 is the fixed answer of the session-data route.
            assert!(
                status.as_u16() < 500 || status == 503,
                "{method} {path}{suffix}"
            );
            assert!(app.manager.swarm_status().total_agents <= MAX_AGENTS);
        }
        app.manager.clear_swarm().await;
    });
});
