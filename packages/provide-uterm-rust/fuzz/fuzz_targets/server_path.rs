// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any request target and body: every one gets an answer, never a 5xx, and an
//! accepted id is one that is safe to use as a name.

#![no_main]

use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::{Request, Uri};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use libfuzzer_sys::fuzz_target;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{
    is_valid_hijack_id, is_valid_id, json_response, AppState, BodyShape, HijackPath, JsonBody,
    MemoryRegistry, PathIds, QueryParams, RouteGroup, ServerBuilder, ServerCore,
};
use provide_uterm::serverconfig::UtermServerConfig;
use tokio::runtime::{Builder, Runtime};
use tower::ServiceExt as _;

fn probes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
        .public("/a/{one}/{two}", post(ids))
        .public("/w/{worker_id}/{hijack_id}", post(lease))
}

async fn ids(path: PathIds, mut query: QueryParams, body: JsonBody) -> Response {
    for name in ["one", "two"] {
        let id = path.get(name).unwrap();
        assert!(is_valid_id(id) && !id.contains(['/', '.', '\\', '\0', '\n']));
    }
    assert!((1..=500).contains(&query.int("n", 1, 1, Some(500))));
    let _ = query.text("s", 8);
    let _ = body.object(BodyShape::Dict);
    json_response(Default::default(), &true.into())
}

async fn lease(path: HijackPath) -> Response {
    assert!(is_valid_id(&path.worker_id) && is_valid_hijack_id(&path.hijack_id));
    json_response(Default::default(), &true.into())
}

fn server() -> &'static (Runtime, Router) {
    static SERVER: OnceLock<(Runtime, Router)> = OnceLock::new();
    SERVER.get_or_init(|| {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let config = UtermServerConfig::default();
        let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
        let server = ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new()))
            .test_mode(false)
            .routes(probes)
            .build();
        (runtime, server.handler())
    })
}

fuzz_target!(|input: (u8, &str, &[u8])| {
    let (prefix, target, body) = input;
    let prefix = ["/", "/a/", "/w/", "/a/x/y?n=", "/api/", "/worker/"][usize::from(prefix % 6)];
    let Ok(uri) = format!("{prefix}{target}").parse::<Uri>() else {
        return;
    };
    let request = Request::post(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_vec()));
    let Ok(request) = request else {
        return;
    };
    let (runtime, router) = server();
    let response = runtime.block_on(router.clone().oneshot(request)).unwrap();
    assert!(!response.status().is_server_error());
});
