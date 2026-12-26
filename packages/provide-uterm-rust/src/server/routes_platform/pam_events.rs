// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `POST /api/pam-events`: another server's PAM logins. It only creates or
//! removes the session that stands for a login here; it never relays on.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};

use crate::pycompat::{loads, str_value, truthy};
use crate::server::error::{json_response, ApiError};
use crate::server::routes_sessions::refuse_tenant;
use crate::server::{read_body, AppState, AuthPrincipal, RegistryError, MAX_BODY_BYTES};
use crate::serverauth::Role;

/// The part of a session id a terminal gives: `/dev/pts/3` is `3`.
pub(super) fn tty_slug(tty: &str) -> String {
    let name = tty.rsplit('/').next().unwrap_or_default();
    let words = name.split(|character: char| !character.is_ascii_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    if words.is_empty() {
        "tty".to_owned()
    } else {
        words.join("-")
    }
}

/// `str(body.get(key) or default)`.
fn text(body: &Map<String, Value>, key: &str, default: &str) -> String {
    let given = body.get(key).filter(|value| truthy(value));
    given.map_or_else(|| default.to_owned(), str_value)
}

pub(super) async fn ingest(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    request: Request,
) -> Result<Response, ApiError> {
    let relays =
        state.authz.is_admin(&principal).await || principal.has_any_role(&[Role::Operator]);
    if !relays {
        return Err(ApiError::forbidden("insufficient role privileges"));
    }
    if !state.authz.can_create_session(&principal).await {
        return Err(ApiError::insufficient());
    }
    let body = read_body(request.into_body(), MAX_BODY_BYTES).await?;
    let body = std::str::from_utf8(&body).ok();
    let Some(Value::Object(body)) = body.and_then(|body| loads(body).ok()) else {
        let body = json!({"error": "invalid_json"});
        return Err(ApiError::with_body(StatusCode::BAD_REQUEST, body));
    };
    let unprocessable = |body| ApiError::with_body(StatusCode::UNPROCESSABLE_ENTITY, body);
    refuse_tenant(&body)?;
    let event = text(&body, "event", "");
    if event != "open" && event != "close" {
        let body = json!({"error": "unknown_event", "event": event});
        return Err(unprocessable(body));
    }
    let username = text(&body, "username", "");
    if username.is_empty() {
        return Err(unprocessable(json!({"error": "missing_username"})));
    }
    let tty = text(&body, "tty", "");
    let session_id = format!("pam-{username}-{}", tty_slug(&tty));
    let is_theirs = || async {
        match state.registry.definition(&session_id).await {
            Some(login) => state.authz.belongs(&principal, &login).await,
            None => false,
        }
    };
    let action = if event == "close" {
        // One of another tenant is not there: its login has not ended.
        let result = if is_theirs().await {
            state.remove_session(&session_id).await
        } else {
            Err(RegistryError::NotFound)
        };
        match result {
            Ok(()) | Err(RegistryError::NotFound) => "deleted",
            Err(error) => return Err(ApiError::from_registry(&session_id, &error)),
        }
    } else {
        let terminal = if tty.is_empty() { "pam" } else { &tty };
        let session = json!({
            "session_id": session_id,
            "display_name": format!("{username} ({terminal})"),
            "connector_type": "shell",
            "connector_config": {},
            "input_mode": "open",
            "auto_start": false,
            // It ends with the login, not when its last viewer leaves.
            "ephemeral": false,
            "tags": ["pam", text(&body, "mode", "notify"), username],
            "recording_enabled": false,
            "owner": username,
            "tenant_id": principal.tenant_id,
            "visibility": "operator",
        });
        let session = session.as_object().cloned().unwrap_or_default();
        match state.registry.create(session).await {
            Ok(_) => {}
            // The login is known already.
            Err(RegistryError::Conflict(_)) if is_theirs().await => {}
            Err(error) => return Err(ApiError::from_registry(&session_id, &error)),
        }
        "created"
    };
    let answer = json!({"ok": true, "session_id": session_id, "action": action});
    Ok(json_response(StatusCode::OK, &answer))
}
