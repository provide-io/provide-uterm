// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changing a worker's input mode and dropping its connection.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::body::Fields;
use crate::hub::{parse_input_mode, InputModeDenied};
use crate::server::state::AppState;
use crate::server::{json_response, log_info, ApiError, JsonBody, WorkerId, HUB_FAILED};

pub(super) async fn input_mode(
    State(state): State<AppState>,
    WorkerId(worker_id): WorkerId,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let mut fields = Fields::required(body)?;
    let mode = fields.input_mode();
    fields.check()?;
    let mode = if state
        .registry
        .definition(&worker_id)
        .await
        .is_some_and(|d| d.connector_type == "external")
    {
        "hijack".to_owned()
    } else {
        mode
    };
    // The field was checked to be one of the two.
    let parsed = parse_input_mode(&mode)
        .map_err(|error| ApiError::internal("input_mode", &error, HUB_FAILED))?;
    match state.hub.set_input_mode(&worker_id, parsed).await {
        Ok(()) => {
            log_info(&format!("rest_input_mode_ok mode={mode}"));
            Ok(json_response(
                StatusCode::OK,
                &json!({"ok": true, "input_mode": mode, "worker_id": worker_id}),
            ))
        }
        Err(InputModeDenied::NotFound) => Err(ApiError::error(
            StatusCode::NOT_FOUND,
            "No worker registered.",
        )),
        Err(InputModeDenied::ActiveHijack) => Err(ApiError::error(
            StatusCode::CONFLICT,
            "Cannot switch to open while hijack is active.",
        )),
        Err(error @ InputModeDenied::Cancelled) => {
            Err(ApiError::internal("set_input_mode", &error, HUB_FAILED))
        }
    }
}

pub(super) async fn disconnect_worker(
    State(state): State<AppState>,
    WorkerId(worker_id): WorkerId,
) -> Result<Response, ApiError> {
    let disconnected = state.hub.disconnect_worker(&worker_id).await;
    if !disconnected.map_err(|error| ApiError::internal("disconnect_worker", &error, HUB_FAILED))? {
        return Err(ApiError::error(
            StatusCode::NOT_FOUND,
            "No worker connected.",
        ));
    }
    log_info("rest_disconnect_ok");
    Ok(json_response(
        StatusCode::OK,
        &json!({"ok": true, "worker_id": worker_id}),
    ))
}
