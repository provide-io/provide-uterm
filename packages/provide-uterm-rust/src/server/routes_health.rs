// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Liveness, readiness, health, and what the server says about itself.
//!
//! Go: `routes_health.go`. The posture report follows the Python reference;
//! the Go port's has other keys.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde_json::{json, Value};

use super::auth::AuthPrincipal;
use super::error::json_response;
use super::posture::security_posture;
use super::routes::RouteGroup;
use super::state::{AppState, ServerState};
use crate::pycompat::round_to;
use crate::serverauth::Role;
use crate::serverconfig::{CaptureOwner, CaptureSocketMode, ControlPlaneBackend, PamMode};

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
        .public("/api/health", get(health))
        .public("/healthz", get(healthz))
        .public("/readyz", get(readyz))
        .route("/api/security-posture", get(posture))
        .route("/api/durability/capabilities", get(durability))
}

/// The optional behaviour a client can only learn from here.
fn features(state: &ServerState) -> Vec<&'static str> {
    let (persistence, pam) = (&state.config.session_persistence, &state.config.pam);
    let mut features = vec!["viewers.revoke.subject"];
    if persistence.persist_capture {
        features.push("sessions.capture.persist");
    }
    if persistence.previous_keep_days > 0 {
        features.extend(["sessions.previous", "sessions.previous.owner"]);
    }
    if pam.capture_socket_mode == CaptureSocketMode::OwnerAndGroup {
        features.push("capture.socket_mode");
    }
    if pam.mode == PamMode::Capture {
        match pam.capture_owner {
            CaptureOwner::PamUser => features.push("sessions.capture.owner.pam_user"),
            CaptureOwner::Hook => features.push("sessions.capture.owner.hook"),
            CaptureOwner::None => {}
        }
        features.extend(["capture.input", "sessions.capture.adopt"]);
    }
    features
}

async fn health(State(state): State<AppState>) -> Response {
    if !state.is_ready() {
        let starting = json!({
            "status": "starting", "ok": false, "ready": false, "service": "uterm-server",
        });
        return json_response(StatusCode::SERVICE_UNAVAILABLE, &starting);
    }
    let body = json!({
        "status": "ok",
        "ok": true,
        "ready": true,
        "service": "uterm-server",
        "version": state.version,
        "uptime_s": round_to(state.uptime_s(), 2),
        "active_sessions": state.registry.count().await,
        "control_plane_backend": state.config.control_plane.backend.as_str(),
        "features": features(&state),
    });
    json_response(StatusCode::OK, &body)
}

async fn healthz() -> Response {
    json_response(StatusCode::OK, &json!({"status": "ok"}))
}

async fn readyz(State(state): State<AppState>) -> Response {
    if state.is_ready() {
        json_response(StatusCode::OK, &json!({"status": "ready"}))
    } else {
        json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({"status": "not_ready"}),
        )
    }
}

/// The whole posture for admins and operators, the verdict for anyone else.
async fn posture(State(state): State<AppState>, principal: AuthPrincipal) -> Response {
    let mut posture = security_posture(&state.config, &state.declared_auth_mode);
    if !principal.has_any_role(&[Role::Admin, Role::Operator]) {
        posture.retain(|key, _| key == "environment" || key == "secure");
    }
    json_response(StatusCode::OK, &Value::Object(posture))
}

async fn durability(State(state): State<AppState>) -> Response {
    let backend = state.config.control_plane.backend;
    // Without a gateway there are no registered SSH keys, kept or not.
    let has_keys = !state.config.auth.gateways.is_empty();
    let mut durable = Vec::new();
    let mut process_local = vec![
        "tunnel_tokens",
        "webhook_registrations",
        "fanout_groups",
        "approvals",
        "leases",
        "live_session_arbitration",
        "session_registry_runtime_state",
    ];
    if backend == ControlPlaneBackend::Sqlite {
        durable.push("resume_tokens");
    }
    if has_keys {
        let keeps = match backend {
            ControlPlaneBackend::Memory => &mut process_local,
            ControlPlaneBackend::Sqlite => &mut durable,
        };
        keeps.push("ssh_keys");
    }
    let kept = if has_keys {
        "SQLite mode persists only the resume-token store and the registered SSH keys."
    } else {
        "SQLite mode persists only the resume-token store wired into the factory."
    };
    let body = json!({
        "control_plane_backend": backend.as_str(),
        "durable_state": durable,
        "process_local_state": process_local,
        "ha_safe": false,
        "notes": [
            kept,
            "Session records, approvals, and hijack leases are in-memory and are lost on restart.",
            "Tunnel tokens, webhook registrations, and fan-out groups remain process-local.",
            "Run one active FastAPI control-plane instance, or use the durable backend for HA \
             deployments.",
        ],
    });
    json_response(StatusCode::OK, &body)
}
