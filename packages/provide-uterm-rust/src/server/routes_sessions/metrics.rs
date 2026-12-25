// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The counters, as JSON and for Prometheus.

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde_json::json;

use crate::server::{json_response, AppState};

// `security.metrics_require_auth` changes nothing: like every `/api` route,
// both have admitted authenticated callers only before it is looked at.
pub(super) async fn json(State(state): State<AppState>) -> Response {
    let body = json!({"metrics": state.metrics.snapshot()});
    json_response(StatusCode::OK, &body)
}

pub(super) async fn prometheus(State(state): State<AppState>) -> Response {
    let kind = "text/plain; version=0.0.4; charset=utf-8";
    ([(CONTENT_TYPE, kind)], state.metrics.prometheus()).into_response()
}
