// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Taking a session's share links back (Go `routes_viewers.go`, Python
//! `routes/viewers.py`).

use std::collections::HashSet;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use serde_json::{json, Value};

use crate::hub::BrowserConn;
use crate::pycompat::loads_strict;
use crate::server::audit::{Audit, SourceIp};
use crate::server::{
    json_response, read_body, ApiError, AppState, AuthPrincipal, RouteGroup, SessionId,
};
use crate::serverauth::{
    is_share_subject_of, Capability, ShareViewerRevocationError, SHARE_VIEWER_REVOKE_BODY_MAX_BYTES,
};

/// How the socket of a revoked viewer is closed. The code is one for
/// applications, so that a client can tell this from a dropped connection and
/// stop reconnecting; it echoes HTTP 410.
const CLOSE_CODE: u16 = 4410;
const CLOSE_REASON: &str = "viewer access revoked";

pub(super) fn routes(group: RouteGroup) -> RouteGroup {
    group.route("/api/sessions/{session_id}/viewers/revoke", post(revoke))
}

fn invalid_body() -> ApiError {
    ApiError::unprocessable("invalid request body")
}

fn too_many(message: &str) -> ApiError {
    ApiError::detail(StatusCode::TOO_MANY_REQUESTS, message)
}

/// The share subject a body names, or `None` for every viewer of the session.
///
/// Nothing, blanks, `null` and `{}` mean every viewer. Anything else must be
/// exactly `{"subject": "…"}`: a misspelt key is refused rather than taken for
/// "everyone", whose sockets the caller meant to leave open.
fn requested_subject(body: &[u8], session_id: &str) -> Result<Option<String>, ApiError> {
    let blank = |byte: &u8| b" \t\r\n".contains(byte);
    if body.iter().all(blank) {
        return Ok(None);
    }
    // Refuses invalid UTF-8 and lone surrogates, as the reference does.
    let body = loads_strict(body).map_err(|_| invalid_body())?;
    let mut fields = match body {
        Value::Null => return Ok(None),
        Value::Object(fields) => fields,
        _ => return Err(invalid_body()),
    };
    let subject = fields.shift_remove("subject");
    if !fields.is_empty() {
        return Err(invalid_body());
    }
    match subject {
        None => Ok(None),
        Some(Value::String(subject)) if is_share_subject_of(&subject, session_id) => {
            Ok(Some(subject))
        }
        Some(Value::String(_)) => Err(ApiError::unprocessable(
            "subject must be a share subject of this session",
        )),
        Some(_) => Err(invalid_body()),
    }
}

async fn revoke(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    SessionId(session_id): SessionId,
    body: Body,
) -> Result<Response, ApiError> {
    // Who may not do this is told so before the body is looked at.
    let session = state
        .mutable_session(&principal, &session_id, Capability::SessionUpdate)
        .await?;
    let body = read_body(body, SHARE_VIEWER_REVOKE_BODY_MAX_BYTES)
        .await
        .map_err(|_| invalid_body())?;
    let subject = requested_subject(&body, &session_id)?;

    forget_ended_sessions(&state).await;
    let revoked_at = match &subject {
        Some(subject) => revoke_subject(&state, &session_id, subject)?,
        None => revoke_everyone(&state, &principal, &source, &session_id).await?,
    };
    let sockets = close_revoked(&state, &session_id).await;
    let closed = sockets.saturating_add(state.end_revoked_streams(&session_id));

    let mut detail = json!({"closed": closed, "revoked_at": revoked_at});
    if let (Some(subject), Some(detail)) = (&subject, detail.as_object_mut()) {
        detail.insert("subject".to_owned(), subject.as_str().into());
    }
    Audit {
        action: "session.viewers.revoke",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &session_id,
        session_tenant_id: session.tenant_id.as_deref(),
        source: &source,
        detail,
    }
    .record(&state)
    .await;

    let mut answer = json!({
        "session_id": session_id,
        "revoked_at": revoked_at,
        "closed": closed,
        "close_code": CLOSE_CODE,
        "close_reason": CLOSE_REASON,
    });
    if let (Some(subject), Some(answer)) = (subject, answer.as_object_mut()) {
        answer.insert("subject".to_owned(), subject.into());
    }
    Ok(json_response(StatusCode::OK, &answer))
}

/// A cutoff outlives its session only until the next revocation, so ended
/// sessions do not fill the table.
async fn forget_ended_sessions(state: &AppState) {
    for session_id in state.authz.share_viewer_revoked_sessions() {
        if state.registry.definition(&session_id).await.is_none() {
            state.authz.forget_share_viewers(&session_id);
        }
    }
}

fn revoke_subject(state: &AppState, session_id: &str, subject: &str) -> Result<f64, ApiError> {
    let now = state.clock.wall();
    let revoked = state
        .authz
        .revoke_share_viewer_subject(session_id, subject, now);
    revoked.map_err(|error| {
        too_many(match error {
            ShareViewerRevocationError::SessionFull => {
                "too many viewers of this session revoked one by one; revoke them all instead"
            }
            ShareViewerRevocationError::Full => {
                "too many viewers revoked one by one; try again later"
            }
        })
    })
}

async fn revoke_everyone(
    state: &AppState,
    principal: &AuthPrincipal,
    source: &SourceIp,
    session_id: &str,
) -> Result<f64, ApiError> {
    // An embedder's service token is a global admin and revokes for everyone,
    // so only others are held to a share of the table. An admin of a tenant is
    // one of them: the table is the whole server's.
    let global = principal.tenant_id.is_none() && state.authz.is_admin(principal).await;
    let revoker = (!global).then(|| principal.person());
    let revoked = state
        .authz
        .revoke_share_viewers(session_id, state.clock.wall(), revoker.as_deref())
        .map_err(|_| too_many("too many sessions with revoked viewers; try again later"))?;
    // That session's earlier links work again.
    if let Some(evicted) = &revoked.evicted {
        let evicted_tenant = state.hub.session_tenant(evicted).await;
        Audit {
            action: "session.viewers.cutoff_evicted",
            principal: &principal.subject_id,
            tenant_id: principal.tenant_id.as_deref(),
            session_id: evicted,
            session_tenant_id: evicted_tenant.as_deref(),
            source,
            detail: json!({"revoked_session_id": session_id}),
        }
        .record(state)
        .await;
    }
    Ok(revoked.cutoff)
}

/// Closes the sockets of the viewers the cutoffs now refuse. The token decides
/// that and not the role, which a provider can resolve to more than viewer.
async fn close_revoked(state: &AppState, session_id: &str) -> usize {
    let revoked: HashSet<BrowserConn> = state
        .roles
        .admitted()
        .iter()
        .filter(|(_, caller)| {
            let authz = &state.authz;
            authz.share_viewer_revoked(&caller.principal, session_id)
        })
        .map(|(conn, _)| conn.clone())
        .collect();
    let hub = &state.hub;
    hub.close_browsers_where(
        session_id,
        |conn, _| revoked.contains(conn),
        CLOSE_CODE,
        CLOSE_REASON,
    )
    .await
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::requested_subject;

    #[test]
    fn a_body_past_the_grammar_never_means_everyone() {
        for everyone in ["", " \t\r\n", "null", "{}", " {} "] {
            assert_eq!(requested_subject(everyone.as_bytes(), "s"), Ok(None));
        }
        for bad in [
            "\u{a0}",
            "[]",
            "1",
            "{\"subjects\":\"share:s:a\"}",
            "{\"subject\":null}",
            "{\"subject\":\"share:s:\\ud800\"}",
            "{\"subject\":\"share:s:a\",\"x\":1}",
            "{",
        ] {
            let error = requested_subject(bad.as_bytes(), "s").unwrap_err();
            assert_eq!(error.body()["detail"], "invalid request body", "{bad}");
        }
        assert!(requested_subject(b"\xff", "s").is_err());
    }

    proptest! {
        #[test]
        fn a_subject_is_always_one_of_the_session(body in prop::collection::vec(any::<u8>(), 0..64),
                                                  tail in ".{0,20}", id in "[a-z]{1,4}") {
            let _ = requested_subject(&body, "s");
            let body = serde_json::json!({"subject": format!("share:{id}:{tail}")}).to_string();
            let read = requested_subject(body.as_bytes(), "s");
            prop_assert_eq!(read.is_ok(), id == "s" && !tail.is_empty());
        }
    }
}
