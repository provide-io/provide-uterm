// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Driving a worker over REST: take the lease, look, type, step, give back.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde_json::{json, Map, Value};
use tokio::sync::oneshot;

use super::body::Fields;
use super::served::Served;
use crate::hub::{
    extract_prompt_id, BrowserConn, HijackDenied, HijackSession, HubError, OwnedInputDenied,
    RestHijackRequest, RestInputError, RestInputOutcome, MAX_EXPECT_REGEX_LEN,
};
use crate::redaction::redact_credentials;
use crate::server::auth::Peer;
use crate::server::connection::Sender;
use crate::server::state::AppState;
use crate::server::visits::Came;
use crate::server::{
    json_response, log_info, log_warn, ApiError, AuthPrincipal, HijackPath, JsonBody, QueryParams,
    WorkerId, HUB_FAILED,
};
use crate::serverauth::Principal;

/// Why a client that closed its sending side gets no lease.
const DONE_SENDING: &str = "The connection was closed before the hijack was acquired.";
const MAX_LEASE_S: i64 = 14_400;
const MAX_KEYS: usize = 10_000;
/// Characters of sent keys an event keeps.
const EVENT_KEYS_CHARS: usize = 120;

type Client = Option<Extension<Peer>>;

pub(super) fn no_lease() -> ApiError {
    ApiError::error(StatusCode::NOT_FOUND, "Invalid or expired hijack session.")
}

fn no_worker() -> ApiError {
    ApiError::error(
        StatusCode::CONFLICT,
        "No worker connected for this session.",
    )
}

fn failed(operation: &str, cause: &dyn std::fmt::Display) -> ApiError {
    ApiError::internal(operation, cause, HUB_FAILED)
}

/// The fields of an object literal.
fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn ok(body: &Value) -> Response {
    json_response(StatusCode::OK, body)
}

/// The live lease `path` names.
pub(super) async fn lease(state: &AppState, path: &HijackPath) -> Result<HijackSession, ApiError> {
    let lease = state.hub.get_rest_session(&path.worker_id, &path.hijack_id);
    lease
        .await
        .map_err(|error| failed("get_rest_session", &error))?
        .ok_or_else(no_lease)
}

/// Refuses a client that calls too often.
pub(super) async fn limit(
    state: &AppState,
    client: &Client,
    worker_id: &str,
    kind: &str,
) -> Result<(), ApiError> {
    let client = client.as_ref().map_or_else(
        || "unknown".to_owned(),
        |Extension(Peer(address))| address.ip().to_canonical().to_string(),
    );
    let allowed = if kind == "rest_acquire" {
        state.hub.allow_rest_acquire_for(&client)
    } else {
        state.hub.allow_rest_send_for(&client)
    };
    if allowed {
        return Ok(());
    }
    let hub = &state.hub;
    hub.metric(&format!("{kind}_rate_limited_total"), 1);
    log_warn(&format!(
        "{kind}_rate_limited client={client} worker_id={worker_id}"
    ));
    let metadata = object(json!({"client_id": client, "limit_type": kind}));
    hub.emit_telemetry("rate_limit.triggered", worker_id, None, None, metadata)
        .await;
    Err(ApiError::error(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    ))
}

/// The fresh expiry of `lease` as a Unix time: a heartbeat may have extended it
/// while this request waited.
pub(super) fn expiry(state: &AppState, path: &HijackPath, lease: &HijackSession) -> f64 {
    let hub = &state.hub;
    let at = hub.get_fresh_hijack_expiry(&path.worker_id, &path.hijack_id, lease.lease_expires_at);
    hub.mono_to_wall(at)
}

pub(super) async fn acquire(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    came: Came,
    WorkerId(worker_id): WorkerId,
    client: Client,
    sender: Option<Extension<Sender>>,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let mut fields = Fields::optional(body)?;
    let owner = fields.owner();
    let lease_s = fields.int("lease_s", 90, 1, MAX_LEASE_S);
    fields.check()?;
    limit(&state, &client, &worker_id, "rest_acquire").await?;

    let request = RestHijackRequest {
        owner,
        lease_s,
        hijack_id: uuid::Uuid::new_v4().to_string(),
        acquired_by: Some(principal.person()),
    };
    // On a task of its own, which goes on when this request is dropped. The
    // lease of a client that is gone would hold the worker paused with nobody
    // knowing the id.
    let (answer, answered) = oneshot::channel();
    let hub = state.hub.clone();
    hub.spawn_background(async move {
        let hijack_id = request.hijack_id.clone();
        let mut outcome = take(&state, &worker_id, request, lease_s).await;
        // One that only closed its sending side cannot be told from one that
        // hung up, so it gets an answer but no lease.
        let gone = outcome.is_ok() && sender.is_some_and(|Extension(sender)| sender.is_done());
        if gone {
            outcome = Err(ApiError::error(StatusCode::BAD_REQUEST, DONE_SENDING));
        }
        if outcome.is_ok() {
            state
                .visits
                .watch_lease(&state, &worker_id, &hijack_id, came);
        }
        if matches!(answer.send(outcome), Err(Ok(_))) || gone {
            log_warn(&format!("rest_acquire_abandoned worker_id={worker_id}"));
            let _ = give_back(&state, &worker_id, &hijack_id).await;
        }
    });
    answered
        .await
        .unwrap_or_else(|error| Err(failed("hijack_acquire", &error)))
}

async fn take(
    state: &AppState,
    worker_id: &str,
    request: RestHijackRequest,
    lease_s: i64,
) -> Result<Response, ApiError> {
    let hub = &state.hub;
    if let Err(error) = hub.cleanup_expired_hijack(worker_id).await {
        log_warn(&format!(
            "hijack_cleanup_failed worker_id={worker_id} error={error}"
        ));
    }
    let session = match hub.try_acquire_rest_hijack(worker_id, request).await {
        Ok(session) => session,
        Err(denied) => {
            log_warn(&format!(
                "rest_acquire_refused worker_id={worker_id} reason={denied}"
            ));
            return Err(match denied {
                HijackDenied::NoWorker => no_worker(),
                HijackDenied::AlreadyHijacked => {
                    hub.metric("hijack_conflicts_total", 1);
                    ApiError::error(StatusCode::CONFLICT, "Worker is already hijacked.")
                }
                HijackDenied::OpenMode => ApiError::error(
                    StatusCode::CONFLICT,
                    "Hijack not available in open input mode.",
                ),
                HijackDenied::Unsupported => {
                    ApiError::error(StatusCode::CONFLICT, denied.to_string())
                }
                HijackDenied::Cancelled | HijackDenied::InvalidHijackId => {
                    failed("try_acquire_rest_hijack", &denied)
                }
            });
        }
    };
    hub.metric("hijack_acquires_total", 1);
    let HijackSession {
        hijack_id, owner, ..
    } = &session;
    log_info(&format!(
        "rest_acquire_ok worker_id={worker_id} hijack_id={hijack_id}"
    ));
    hub.notify_hijack_changed(worker_id, true, Some(owner));
    let event = json!({"hijack_id": hijack_id, "owner": owner, "lease_s": lease_s});
    hub.append_event(worker_id, "hijack_acquired", object(event));
    hub.broadcast_hijack_state(worker_id).await;
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
        "lease_expires_at": hub.mono_to_wall(session.lease_expires_at),
        "owner": owner,
    })))
}

/// Ends a lease and lets everyone know. `false` when there was none.
async fn give_back(state: &AppState, worker_id: &str, hijack_id: &str) -> Result<bool, ApiError> {
    let hub = &state.hub;
    let release = hub.release_rest_hijack_and_resume(worker_id, hijack_id);
    let release = release
        .await
        .map_err(|error| failed("release_rest_hijack", &error))?;
    if release.released {
        // Also when somebody else holds the worker by now: this lease is over.
        hub.notify_hijack_changed(worker_id, false, None);
        hub.broadcast_hijack_state(worker_id).await;
    }
    Ok(release.released)
}

/// The same for a lease that was held, as its events and counters tell it.
async fn release_lease(
    state: &AppState,
    worker_id: &str,
    held: &HijackSession,
) -> Result<bool, ApiError> {
    let HijackSession {
        hijack_id, owner, ..
    } = held;
    if !give_back(state, worker_id, hijack_id).await? {
        return Ok(false);
    }
    let hub = &state.hub;
    hub.metric("hijack_releases_total", 1);
    log_info(&format!(
        "rest_release_ok worker_id={worker_id} hijack_id={hijack_id}"
    ));
    let event = json!({"hijack_id": hijack_id, "owner": owner});
    hub.append_event(worker_id, "hijack_released", object(event));
    hub.prune_if_idle(worker_id);
    Ok(true)
}

/// Takes a lease back whose holder may drive the session no more.
pub(in crate::server) async fn end_lease(state: &AppState, worker_id: &str, hijack_id: &str) {
    let held = state.hub.get_rest_session(worker_id, hijack_id).await;
    if let Ok(Some(held)) = held {
        // A failure is logged there.
        let _ = release_lease(state, worker_id, &held).await;
    }
}

pub(super) async fn heartbeat(
    State(state): State<AppState>,
    came: Came,
    path: HijackPath,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let mut fields = Fields::optional(body)?;
    let lease_s = fields.int("lease_s", 90, 1, MAX_LEASE_S);
    fields.check()?;
    let held = lease(&state, &path).await?;
    let HijackPath {
        worker_id,
        hijack_id,
    } = &path;
    let hub = &state.hub;
    let extended = hub.extend_hijack_lease(worker_id, hijack_id, &held.owner, lease_s);
    let expires_at = extended.ok_or_else(no_lease)?;
    state.visits.carry_over(worker_id, hijack_id, &came);
    let event = json!({"hijack_id": hijack_id, "lease_s": lease_s});
    hub.append_event(worker_id, "hijack_heartbeat", object(event));
    hub.broadcast_hijack_state(worker_id).await;
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
        "lease_expires_at": hub.mono_to_wall(expires_at),
    })))
}

/// The caller as someone terminal text is redacted for.
fn recipient(state: &AppState, principal: &Principal) -> BrowserConn {
    BrowserConn::recipient(Some(state.hub_principal(principal)))
}

pub(super) async fn snapshot(
    State(state): State<AppState>,
    Extension(served): Extension<Arc<Served>>,
    principal: AuthPrincipal,
    path: HijackPath,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let wait_ms = query.int("wait_ms", 1500, 50, Some(10_000));
    query.check()?;
    let held = lease(&state, &path).await?;
    let HijackPath {
        worker_id,
        hijack_id,
    } = &path;
    let hub = &state.hub;
    let after = served.last(worker_id, hijack_id);
    let wait_ms = u32::try_from(wait_ms).unwrap_or(0);
    let newest = tokio::select! {
        newest = hub.wait_for_snapshot(worker_id, wait_ms, Some(after)) => newest,
        () = state.stopping() => None,
    };
    let snapshot = match newest {
        None => None,
        Some(newest) => {
            if let Some(seq) = newest.get("event_seq").and_then(Value::as_u64) {
                served.note(hub, worker_id, hijack_id, seq);
            }
            let reader = recipient(&state, &principal);
            let redacted = hub.redact_snapshot_for_recipient(worker_id, &newest, &reader);
            Some(
                redacted
                    .await
                    .map_err(|error| ApiError::policy_unavailable(&error))?,
            )
        }
    };
    let prompt_id = extract_prompt_id(snapshot.as_ref());
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
        "snapshot": snapshot,
        "prompt_id": prompt_id,
        "lease_expires_at": expiry(&state, &path, &held),
    })))
}

pub(super) async fn events(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    path: HijackPath,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let after_seq = query.int("after_seq", 0, 0, None);
    let limit = query.int("limit", 200, 1, Some(2000));
    query.check()?;
    let held = lease(&state, &path).await?;
    let HijackPath {
        worker_id,
        hijack_id,
    } = &path;
    let hub = &state.hub;
    let after = u64::try_from(after_seq).unwrap_or(0);
    let limit = usize::try_from(limit).unwrap_or(0);
    let found = hub.get_hijack_events_data(worker_id, &held, after, limit);
    let reader = recipient(&state, &principal);
    let rows = found.rows.into_iter().map(Arc::unwrap_or_clone).collect();
    let rows = hub.redact_events_for_recipient(worker_id, rows, &reader);
    let rows = rows
        .await
        .map_err(|error| ApiError::policy_unavailable(&error))?;
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
        "after_seq": after_seq,
        "latest_seq": found.latest_seq,
        "min_event_seq": found.min_event_seq,
        "has_more": rows.len() >= limit,
        "events": rows,
        "lease_expires_at": hub.mono_to_wall(found.fresh_expires),
    })))
}

/// Sends `message` to the worker for the lease's holder.
async fn deliver(state: &AppState, path: &HijackPath, message: Value) -> Result<(), ApiError> {
    let (worker_id, hijack_id) = (&path.worker_id, &path.hijack_id);
    let message = object(message);
    let sent = state
        .hub
        .send_rest_owned_input(worker_id, hijack_id, &message);
    sent.await.map_err(undelivered)?;
    Ok(())
}

fn undelivered(denied: OwnedInputDenied) -> ApiError {
    match denied {
        OwnedInputDenied::InvalidHijack | OwnedInputDenied::NotOwner => no_lease(),
        OwnedInputDenied::NoWorker
        | OwnedInputDenied::SendFailed
        | OwnedInputDenied::Unsupported => no_worker(),
        OwnedInputDenied::Cancelled => failed("send_rest_owned_input", &denied),
    }
}

/// The keys that were delivered, or the answer when the policy kept them from
/// the worker.
fn delivered(outcome: RestInputOutcome) -> Result<String, Result<Response, ApiError>> {
    let pending = |status: &str, mut answer: Map<String, Value>| {
        answer.insert("ok".to_owned(), false.into());
        answer.insert("status".to_owned(), status.into());
        Err(Ok(json_response(StatusCode::ACCEPTED, &answer.into())))
    };
    let refused = |status, message: &str| Err(Err(ApiError::error(status, message)));
    match outcome {
        RestInputOutcome::Sent(keys) => Ok(keys),
        RestInputOutcome::Buffered => pending("buffered", Map::new()),
        RestInputOutcome::Held {
            request_id,
            expires_at,
        } => {
            let request = json!({"request_id": request_id, "expires_at": expires_at});
            pending("approval_required", object(request))
        }
        RestInputOutcome::Blocked(part) => refused(
            StatusCode::FORBIDDEN,
            &format!("Command part blocked by policy: {part}"),
        ),
        RestInputOutcome::Waiting => refused(
            StatusCode::CONFLICT,
            "Earlier input is waiting for approval.",
        ),
        RestInputOutcome::TooLong => refused(StatusCode::BAD_REQUEST, "Input too long."),
    }
}

/// Types `keys` for the lease's holder.
///
/// **Stricter than the reference on purpose.** There the input policy judges
/// what browsers type and lets this route pass, so whoever may take a session
/// over may type what the policy forbids. Here the policy judges both alike:
///
/// - what it forbids is refused with 403, and nothing is typed;
/// - what it wants approved is answered with 202, `ok: false`, `status:
///   "approval_required"` and the `request_id`. It is typed once an admin other
///   than the sender approves, if the lease is still held; until then further
///   keys get 409;
/// - a line that is not complete is kept and answered with 202, `ok: false` and
///   `status: "buffered"`, since a command in pieces would escape judgement.
///   `sent` then holds the whole line.
///
/// Without a policy keys are typed as they come.
pub(super) async fn send(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    came: Came,
    path: HijackPath,
    client: Client,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let mut fields = Fields::required(body)?;
    let keys = fields.required_text("keys", MAX_KEYS);
    let expect_prompt_id = fields.nullable_text("expect_prompt_id", 200);
    let expect_regex = fields.nullable_text("expect_regex", MAX_EXPECT_REGEX_LEN);
    let timeout_ms = fields.int("timeout_ms", 2000, 100, 30_000);
    let poll_ms = fields.int("poll_interval_ms", 120, 50, 5000);
    fields.check()?;
    let HijackPath {
        worker_id,
        hijack_id,
    } = &path;
    limit(&state, &client, worker_id, "rest_send").await?;
    let held = lease(&state, &path).await?;
    let hub = &state.hub;
    let refuse = |message: String| Err(ApiError::error(StatusCode::BAD_REQUEST, message));
    if keys.is_empty() {
        return refuse("keys must not be empty.".to_owned());
    }
    let (length, most) = (keys.chars().count(), hub.max_input_chars());
    if length > most {
        return refuse(format!("keys too long: {length} > {most}"));
    }
    let guard = hub.wait_for_guard(
        worker_id,
        expect_prompt_id.as_deref(),
        expect_regex.as_deref(),
        u32::try_from(timeout_ms).unwrap_or(0),
        u32::try_from(poll_ms).unwrap_or(0),
    );
    let guard = tokio::select! {
        guard = guard => guard,
        () = state.stopping() => return Err(ApiError::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server shutting down",
        )),
    };
    let prompt_id = extract_prompt_id(guard.snapshot.as_deref());
    if !guard.matched {
        let reason = guard.reason.filter(|reason| !reason.is_empty());
        let reason = reason.unwrap_or_else(|| "prompt_guard_not_satisfied".to_owned());
        return Err(ApiError::with_body(
            StatusCode::CONFLICT,
            json!({"error": reason, "current_prompt_id": prompt_id}),
        ));
    }
    // The lease is checked again here, after the wait.
    let sender = recipient(&state, &principal);
    let outcome = hub
        .submit_rest_input(worker_id, hijack_id, &sender, &keys)
        .await
        .map_err(|error| match error {
            RestInputError::Denied(denied) => undelivered(denied),
            RestInputError::Hub(HubError::ApprovalDuplicateId) => {
                ApiError::error(StatusCode::CONFLICT, "Approval request ID collision.")
            }
            RestInputError::Hub(HubError::ApprovalCapacity) => {
                ApiError::error(StatusCode::TOO_MANY_REQUESTS, "Too many approval requests.")
            }
            RestInputError::Hub(error) => failed("submit_rest_input", &error),
        })?;
    let sent = match delivered(outcome) {
        Ok(sent) => sent,
        Err(answer) => {
            log_info(&format!(
                "rest_send_withheld worker_id={worker_id} hijack_id={hijack_id} keys_len={length}"
            ));
            return answer;
        }
    };
    log_info(&format!(
        "rest_send_ok worker_id={worker_id} hijack_id={hijack_id} keys_len={length}"
    ));
    // Redacted whole: a cut could leave part of a secret that no rule knows.
    let kept = redact_credentials(&sent);
    let kept: String = kept.chars().take(EVENT_KEYS_CHARS).collect();
    state.visits.carry_over(worker_id, hijack_id, &came);
    let event = json!({
        "hijack_id": hijack_id,
        "keys": kept,
        "expect_prompt_id": expect_prompt_id,
        "expect_regex": expect_regex,
    });
    hub.append_event(worker_id, "hijack_send", object(event));
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
        "sent": sent,
        "matched_prompt_id": prompt_id,
        "lease_expires_at": expiry(&state, &path, &held),
    })))
}

pub(super) async fn step(
    State(state): State<AppState>,
    came: Came,
    path: HijackPath,
    client: Client,
) -> Result<Response, ApiError> {
    let HijackPath {
        worker_id,
        hijack_id,
    } = &path;
    limit(&state, &client, worker_id, "rest_step").await?;
    let held = lease(&state, &path).await?;
    let hub = &state.hub;
    let step = json!({
        "type": "control",
        "action": "step",
        "owner": held.owner,
        "lease_s": 0,
        "ts": hub.clock().wall(),
    });
    deliver(&state, &path, step).await?;
    state.visits.carry_over(worker_id, hijack_id, &came);
    hub.append_event(
        worker_id,
        "hijack_step",
        object(json!({"hijack_id": hijack_id})),
    );
    hub.metric("hijack_steps_total", 1);
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
        "lease_expires_at": expiry(&state, &path, &held),
    })))
}

/// Whether the caller took the lease, owns the session or runs the server.
/// Knowing the lease's id is not enough.
async fn may_release(
    state: &AppState,
    principal: &Principal,
    worker_id: &str,
    lease: &HijackSession,
) -> bool {
    let Some(acquired_by) = &lease.acquired_by else {
        return true;
    };
    if *acquired_by == principal.person() {
        return true;
    }
    let authz = &state.authz;
    let Some(session) = state.registry.definition(worker_id).await else {
        return authz.is_admin(principal).await;
    };
    // A link lets somebody of another tenant drive, whose admin is none here.
    authz.belongs(principal, &session).await
        && (authz.is_owner(principal, &session).await || authz.is_admin(principal).await)
}

pub(super) async fn release(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    path: HijackPath,
) -> Result<Response, ApiError> {
    let held = lease(&state, &path).await?;
    let HijackPath {
        worker_id,
        hijack_id,
    } = &path;
    if !may_release(&state, &principal, worker_id, &held).await {
        return Err(ApiError::error(
            StatusCode::FORBIDDEN,
            "Not the lease owner.",
        ));
    }
    if !release_lease(&state, worker_id, &held).await? {
        return Err(no_lease());
    }
    Ok(ok(&json!({
        "ok": true,
        "worker_id": worker_id,
        "hijack_id": hijack_id,
    })))
}
