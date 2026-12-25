// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session's screen and events.

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};

use crate::hub::{validate_watch_pattern, BrowserConn, PolicyGateError};
use crate::server::routes_pages::streams;
use crate::server::{
    json_of, json_response, ApiError, AppState, AuthPrincipal, PathId, QueryParams, WatchParams,
};

/// Longest a snapshot is waited for, in milliseconds.
const MAX_SNAPSHOT_WAIT_MS: i64 = 10_000;
/// Longest long poll, in milliseconds.
const MAX_WATCH_MS: i64 = 30_000;
/// Most events one long poll returns.
const MAX_WATCH_EVENTS: i64 = 200;
/// Longest pattern, in characters.
pub(in crate::server) const MAX_PATTERN_CHARS: usize = 200;
/// Longest list of event types, in characters.
pub(in crate::server) const MAX_EVENT_TYPES_CHARS: usize = 500;
/// How much longer than it was asked to wait the registry may take.
const WATCH_GRACE: Duration = Duration::from_secs(5);

/// Told when a screen cannot be shown because nobody can say what must be
/// hidden in it.
pub(in crate::server) fn policy_unavailable(error: &PolicyGateError) -> ApiError {
    crate::server::log_error(&format!("output_policy_failed error={error}"));
    ApiError::detail(StatusCode::SERVICE_UNAVAILABLE, "output policy unavailable")
}

/// `event_types` and `pattern`, with an unsafe or malformed pattern refused.
pub(in crate::server) fn watch_filter(
    query: &mut QueryParams,
) -> Result<(Vec<String>, Option<String>), ApiError> {
    let types = query.text("event_types", MAX_EVENT_TYPES_CHARS);
    let pattern = query.text("pattern", MAX_PATTERN_CHARS);
    query.check()?;
    let types = types.unwrap_or_default();
    let types = types.split(',').map(str::trim).filter(|t| !t.is_empty());
    let pattern = pattern.filter(|pattern| !pattern.is_empty());
    if let Some(pattern) = &pattern {
        validate_watch_pattern(pattern)
            .map_err(|_| ApiError::unprocessable("pattern is not a valid regex"))?;
    }
    Ok((types.map(str::to_owned).collect(), pattern))
}

/// How old a snapshot is, in milliseconds; `None` when it does not say when it
/// was taken.
fn age_ms(snapshot: &Map<String, Value>, now: f64) -> Option<i64> {
    let taken = snapshot.get("ts")?.as_f64()?;
    // A worker's clock may be ahead of this one.
    #[allow(clippy::cast_possible_truncation)] // saturates, and is not NaN
    (taken > 0.0).then(|| (((now - taken) * 1000.0) as i64).max(0))
}

pub(super) async fn snapshot(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let wait_ms = query.int("wait_ms", 0, 0, Some(MAX_SNAPSHOT_WAIT_MS));
    query.check()?;
    state.readable_session(&principal, &id).await?;
    let wait_ms = u32::try_from(wait_ms).unwrap_or(0);
    let fresh = if wait_ms == 0 {
        None
    } else {
        tokio::select! {
            fresh = state.hub.wait_for_snapshot(&id, wait_ms, None) => fresh,
            () = state.stopping() => None,
        }
    };
    // What was waited for is unredacted, so it is read again as this caller
    // may see it.
    let recipient = BrowserConn::recipient(Some(state.hub_principal(&principal)));
    let known = state.hub.get_last_snapshot(&id, Some(&recipient)).await;
    let mut snapshot = known.map_err(|error| policy_unavailable(&error))?;
    if snapshot.is_none() {
        // No worker has shown the hub a screen; the connector may have one.
        let last = state.registry.last_snapshot(&id).await;
        let last = last.map_err(|error| ApiError::from_registry(&id, &error))?;
        if let Some(last) = last {
            let hub = &state.hub;
            let redacted = hub.redact_snapshot_for_recipient(&id, &last, &recipient);
            snapshot = Some(redacted.await.map_err(|error| policy_unavailable(&error))?);
        }
    }
    let Some(mut snapshot) = snapshot else {
        return Ok(json_response(StatusCode::OK, &Value::Null));
    };
    let age = age_ms(&snapshot, state.clock.wall());
    let source = if fresh.is_some() { "fresh" } else { "cache" };
    snapshot.insert("snapshot_age_ms".to_owned(), age.into());
    snapshot.insert("snapshot_source".to_owned(), source.into());
    snapshot.insert("snapshot_requested".to_owned(), (wait_ms > 0).into());
    Ok(json_response(StatusCode::OK, &Value::Object(snapshot)))
}

pub(super) async fn recent(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let limit = query.int("limit", 100, 1, Some(500));
    query.check()?;
    state.readable_session(&principal, &id).await?;
    let limit = usize::try_from(limit).unwrap_or(1);
    let events = state.registry.events(&id, limit).await;
    let events = events.map_err(|error| ApiError::from_registry(&id, &error))?;
    let reader = BrowserConn::recipient(Some(state.hub_principal(&principal)));
    let shown = state.hub.redact_events_for_recipient(&id, events, &reader);
    let events = shown.await.map_err(|error| policy_unavailable(&error))?;
    json_of(StatusCode::OK, &events)
}

pub(super) async fn watch(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let timeout_ms = query.int("timeout_ms", 5000, 100, Some(MAX_WATCH_MS));
    let max_events = query.int("max_events", 50, 1, Some(MAX_WATCH_EVENTS));
    let (event_types, pattern) = watch_filter(&mut query)?;
    state.readable_session(&principal, &id).await?;
    let _slot = streams::admit(&state, &principal)?;
    let timeout_ms = u64::try_from(timeout_ms).unwrap_or(0);
    let params = WatchParams {
        timeout_ms,
        event_types,
        pattern,
        max_events: usize::try_from(max_events).unwrap_or(1),
        reader: Some(BrowserConn::recipient(Some(
            state.hub_principal(&principal),
        ))),
    };
    let ended = || async {
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(timeout_ms) + WATCH_GRACE) => {}
            () = state.stopping() => {}
        }
    };
    let batch = tokio::select! {
        batch = state.registry.watch_events(&id, params) => {
            batch.map_err(|error| ApiError::from_registry(&id, &error))?
        }
        () = ended() => {
            let nothing = json!({"events": [], "dropped_count": 0, "timed_out": true});
            return Ok(json_response(StatusCode::OK, &nothing));
        }
    };
    // Revoked while it waited, the caller may no longer see what came.
    if state.authz.share_viewer_revoked(&principal, &id) {
        return Err(ApiError::insufficient());
    }
    Ok(json_response(StatusCode::OK, &Value::Object(batch)))
}
