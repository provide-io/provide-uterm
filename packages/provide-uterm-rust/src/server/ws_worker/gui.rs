// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The graphical console of a worker: attach one, look at it, use it.
//!
//! The human VNC relay is with the platform routes.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Map, Value};

use super::console;
use super::hijack::lease;
use crate::graphical::Scope;
use crate::gui::{encode_image, GraphicalSession, GuiError};
use crate::hub::{HijackSession, SessionEnd};
use crate::pycompat::loads_strict;
use crate::server::routes::RouteGroup;
use crate::server::state::AppState;
use crate::server::visits::Came;
use crate::server::WorkerAccess::{Hijack, Read};
use crate::server::{
    json_response, log_info, log_warn, read_body, ApiError, AuthPrincipal, HijackPath, WorkerId,
    GUI_FAILED, HUB_FAILED, MAX_BODY_BYTES,
};
use crate::serverauth::{Capability, Principal, SystemResolver};

const LEFT_BUTTON: u8 = 1;

pub(super) fn add(group: RouteGroup) -> RouteGroup {
    group
        .worker_route("/worker/{worker_id}/gui/attach", Hijack, post(attach))
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/gui/screenshot",
            Read,
            get(screenshot),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/gui/click",
            Hijack,
            post(click),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/gui/type",
            Hijack,
            post(type_text),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/gui/key",
            Hijack,
            post(key),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/gui/drag",
            Hijack,
            post(drag),
        )
}

/// A body of which only what is usable counts: anything but a JSON object is
/// an empty one, and a field of another type is absent.
#[derive(Debug, Default)]
pub(super) struct Lenient(Map<String, Value>);

impl Lenient {
    pub(super) fn from_bytes(bytes: &[u8]) -> Self {
        match loads_strict(bytes) {
            Ok(Value::Object(object)) => Self(object),
            _ => Self::default(),
        }
    }

    async fn read(body: axum::body::Body) -> Result<Self, ApiError> {
        let bytes = read_body(body, MAX_BODY_BYTES).await?;
        Ok(Self::from_bytes(&bytes))
    }

    /// An integer, or a text that is one.
    pub(super) fn int(&self, name: &str) -> i64 {
        match self.0.get(name) {
            Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
            Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
            _ => 0,
        }
    }

    pub(super) fn text(&self, name: &str) -> Option<&str> {
        self.0.get(name).and_then(Value::as_str)
    }
}

/// The X11 keysym of a named key; 0 for one that is not known.
pub(super) fn key_sym(name: &str) -> u32 {
    match name {
        "Enter" => 0xFF0D,
        "Tab" => 0xFF09,
        "Esc" => 0xFF1B,
        "Backspace" => 0xFF08,
        "Up" => 0xFF52,
        "Down" => 0xFF54,
        "Left" => 0xFF51,
        "Right" => 0xFF53,
        _ => 0,
    }
}

/// A button's bit in an RFB button mask.
pub(super) fn button_mask(name: &str) -> Option<u8> {
    match name {
        "left" => Some(LEFT_BUTTON),
        "middle" => Some(2),
        "right" => Some(4),
        _ => None,
    }
}

fn no_session() -> ApiError {
    ApiError::error(StatusCode::NOT_FOUND, "session not found")
}

fn failed(error: &GuiError) -> ApiError {
    ApiError::internal("gui", error, GUI_FAILED)
}

async fn attach(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    WorkerId(worker_id): WorkerId,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    let capability = Capability::GraphicalAttach;
    if !state.authz.has_capability(&principal, capability).await {
        return Err(ApiError::error(
            StatusCode::FORBIDDEN,
            "insufficient privileges",
        ));
    }
    let body = Lenient::read(body).await?;
    let target_id = body.text("target_id").unwrap_or_default().trim().to_owned();
    if target_id.is_empty() {
        return Err(ApiError::error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "target_id is required for gui attach",
        ));
    }
    // The tenant is the caller's, never what the request says.
    let tenant = principal.tenant_id.as_deref().unwrap_or_default();
    let scope = Scope::for_tenant(tenant)
        .ok_or_else(|| ApiError::error(StatusCode::FORBIDDEN, "graphical target access denied"))?;
    // Finding the target takes time, and the console decides how long it takes
    // to answer.
    let end = state.hub.registry().session_end(&worker_id);
    let registry = Arc::clone(&state.graphical);
    let wanted = target_id.clone();
    // The registry may read a database.
    let target = tokio::task::spawn_blocking(move || registry.get(&scope, &wanted))
        .await
        .map_err(|error| ApiError::internal("graphical_target", &error, GUI_FAILED))?
        .map_err(|error| ApiError::internal("graphical_target", &error, GUI_FAILED))?
        .ok_or_else(|| ApiError::error(StatusCode::NOT_FOUND, "target not found"))?;

    let block_private = state.config.security.block_private_connector_targets;
    let session = tokio::select! {
        session = console::open(&target, block_private, &SystemResolver) => session?,
        () = end.ended() => return Err(no_session()),
    };
    put(&state, &worker_id, &session, &end)?;
    log_info(&format!(
        "gui_attach_ok worker_id={worker_id} target_id={target_id}"
    ));
    Ok(json_response(
        StatusCode::OK,
        &json!({"ok": true, "target_id": target_id}),
    ))
}

/// Gives a worker its console and closes the one it had. The worker need not
/// be connected.
fn put(
    state: &AppState,
    worker_id: &str,
    session: &Arc<dyn GraphicalSession>,
    end: &SessionEnd,
) -> Result<(), ApiError> {
    let hub = &state.hub;
    let _ = hub.get_or_create(worker_id);
    let attached = hub
        .registry()
        .attach_console(worker_id, Arc::clone(session), end);
    match attached {
        Ok(previous) => {
            if let Some(Err(error)) = previous.map(|previous| previous.close()) {
                log_warn(&format!("gui_previous_close_failed error={error}"));
            }
            Ok(())
        }
        // Removed again in between: nobody would ever close the new one.
        Err(error) => {
            let _ = session.close();
            if end.has_ended() {
                return Err(no_session());
            }
            Err(ApiError::internal("gui_attach", &error, HUB_FAILED))
        }
    }
}

fn console_of(state: &AppState, worker_id: &str) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let session = state.hub.registry().graphical_session(worker_id);
    session.ok_or_else(|| ApiError::error(StatusCode::NOT_FOUND, "No graphical session attached."))
}

async fn screenshot(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    path: HijackPath,
) -> Result<Response, ApiError> {
    let (held, console) = leased(&state, &principal, &path).await?;
    // Encoding a large screen takes a while.
    let png = tokio::task::spawn_blocking(move || {
        console.screenshot().and_then(|image| encode_image(&image))
    });
    let png = png
        .await
        .map_err(|error| ApiError::internal("gui", &error, GUI_FAILED))?
        .map_err(|error| failed(&error))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "ok": true,
            "worker_id": path.worker_id,
            "hijack_id": path.hijack_id,
            "screenshot": STANDARD.encode(png),
            "lease_expires_at": state.hub.mono_to_wall(held.lease_expires_at),
        }),
    ))
}

/// The caller's own lease and the console behind it. Reading a console and
/// driving it are both for who holds the lease: knowing its id is not enough.
async fn leased(
    state: &AppState,
    principal: &Principal,
    path: &HijackPath,
) -> Result<(HijackSession, Arc<dyn GraphicalSession>), ApiError> {
    let held = lease(state, path).await?;
    let taker = held.acquired_by.as_deref();
    if taker.is_some_and(|taker| taker != principal.person()) {
        return Err(ApiError::error(
            StatusCode::FORBIDDEN,
            "hijack lease not owned by caller",
        ));
    }
    let console = console_of(state, &path.worker_id)?;
    Ok((held, console))
}

/// The answer to whoever drove the console, whose lease lasts as long as the
/// sign-in they came with.
fn used(
    state: &AppState,
    path: &HijackPath,
    came: &Came,
    outcome: Result<(), GuiError>,
) -> Result<Response, ApiError> {
    outcome.map_err(|error| failed(&error))?;
    let HijackPath {
        worker_id,
        hijack_id,
    } = path;
    state.visits.carry_over(worker_id, hijack_id, came);
    Ok(json_response(StatusCode::OK, &json!({"ok": true})))
}

fn press(console: &dyn GraphicalSession, sym: u32) -> Result<(), GuiError> {
    console.inject_key(sym, true)?;
    console.inject_key(sym, false)
}

async fn click(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    came: Came,
    path: HijackPath,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    let (_, console) = leased(&state, &principal, &path).await?;
    let body = Lenient::read(body).await?;
    let mask = button_mask(body.text("button").unwrap_or("left")).ok_or_else(|| {
        ApiError::error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid button: must be left, middle, or right",
        )
    })?;
    let (x, y) = (body.int("x"), body.int("y"));
    let pressed = console.inject_pointer(x, y, mask);
    let released = pressed.and_then(|()| console.inject_pointer(x, y, 0));
    used(&state, &path, &came, released)
}

async fn type_text(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    came: Came,
    path: HijackPath,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    let (_, console) = leased(&state, &principal, &path).await?;
    let body = Lenient::read(body).await?;
    let mut keys = body.text("text").unwrap_or_default().chars();
    let typed = keys.try_for_each(|key| press(console.as_ref(), key.into()));
    used(&state, &path, &came, typed)
}

async fn key(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    came: Came,
    path: HijackPath,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    let (_, console) = leased(&state, &principal, &path).await?;
    let body = Lenient::read(body).await?;
    let sym = key_sym(body.text("key_name").unwrap_or_default());
    used(&state, &path, &came, press(console.as_ref(), sym))
}

async fn drag(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    came: Came,
    path: HijackPath,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    let (_, console) = leased(&state, &principal, &path).await?;
    let body = Lenient::read(body).await?;
    let start = (body.int("start_x"), body.int("start_y"));
    let end = (body.int("end_x"), body.int("end_y"));
    let mut moves = [(start, LEFT_BUTTON), (end, LEFT_BUTTON), (end, 0)].into_iter();
    let moved = moves.try_for_each(|((x, y), mask)| console.inject_pointer(x, y, mask));
    used(&state, &path, &came, moved)
}
