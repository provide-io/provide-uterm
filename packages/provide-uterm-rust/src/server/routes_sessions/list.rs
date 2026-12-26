// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Listing sessions, and deleting many.

use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::server::audit::{Audit, SourceIp};
use crate::server::body::finite_number;
use crate::server::{
    json_of, json_response, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody, QueryParams,
    SessionLifecycle, SessionStatus,
};
use crate::serverauth::Capability;

/// Most `tag` parameters considered.
const MAX_TAGS: usize = 64;

/// What a listing keeps, and how it is ordered.
struct Filter {
    tags: Vec<String>,
    connector_type: Option<String>,
    visibility: Option<String>,
    state: Option<String>,
    search: Option<String>,
}

/// The parameter unless it is empty, which filters nothing.
fn nonempty(query: &QueryParams, name: &str) -> Option<String> {
    let value = query.raw(name).filter(|value| !value.is_empty());
    value.map(str::to_owned)
}

impl Filter {
    fn read(query: &mut QueryParams, uri: &Uri) -> Self {
        let pairs = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
        let tags = pairs.filter(|(name, _)| name == "tag").take(MAX_TAGS);
        Self {
            tags: tags.map(|(_, tag)| tag.into_owned()).collect(),
            connector_type: nonempty(query, "connector_type"),
            visibility: nonempty(query, "visibility"),
            state: nonempty(query, "state"),
            search: query
                .text("q", 200)
                .filter(|q| !q.is_empty())
                .map(|q| q.to_lowercase()),
        }
    }

    fn keeps(&self, status: &SessionStatus) -> bool {
        let is = |wanted: &Option<String>, value: &str| {
            wanted.as_ref().is_none_or(|wanted| wanted == value)
        };
        let found = |search: &String| {
            let mut texts = [&status.session_id, &status.display_name]
                .into_iter()
                .chain(&status.tags);
            texts.any(|text| text.to_lowercase().contains(search))
        };
        (self.tags.is_empty() || self.tags.iter().any(|tag| status.tags.contains(tag)))
            && is(&self.connector_type, &status.connector_type)
            && is(&self.visibility, &status.visibility)
            && is(&self.state, status.lifecycle_state.as_str())
            && self.search.as_ref().is_none_or(found)
    }
}

/// Bounds were checked, so this never falls back.
fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

pub(super) async fn list(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    mut query: QueryParams,
    uri: Uri,
) -> Result<Response, ApiError> {
    let filter = Filter::read(&mut query, &uri);
    let limit = count(query.int("limit", 50, 1, Some(200)));
    let offset = count(query.int("offset", 0, 0, None));
    query.check()?;

    let mut kept = Vec::new();
    let authz = &state.authz;
    for mut item in state.registry.list().await {
        let readable = authz.can_read_session(&principal, &item.definition);
        if readable.await && filter.keeps(&item.status) {
            if !authz.reaches(&principal, &item.definition).await {
                item.status.hide_owner();
            }
            kept.push(item.status);
        }
    }
    let key = match query.raw("sort") {
        Some("display_name") => |status: &SessionStatus| status.display_name.clone(),
        Some("session_id") => |status: &SessionStatus| status.session_id.clone(),
        _ => |status: &SessionStatus| status.created_at.clone(),
    };
    if query.raw("order") == Some("asc") {
        kept.sort_by_cached_key(key);
    } else {
        // Equal ones keep their order this way round as well.
        kept.sort_by_cached_key(|status| std::cmp::Reverse(key(status)));
    }
    let page: Vec<_> = kept.into_iter().skip(offset).take(limit).collect();
    json_of(StatusCode::OK, &page)
}

/// Which sessions a bulk delete takes.
struct Doomed {
    state: Option<SessionLifecycle>,
    older_than_s: Option<f64>,
}

impl Doomed {
    /// Reads the `filter` of `body`; an empty one takes every session. What is
    /// not understood is refused: passing over it would take more than was
    /// asked for.
    fn read(body: &Map<String, Value>) -> Result<Self, ApiError> {
        let refused = |why: &str| Err(ApiError::unprocessable(why));
        let Some(Value::Object(filter)) = body.get("filter") else {
            return refused("filter must be an object");
        };
        if body.len() > 1 {
            return refused("nothing but filter may be given");
        }
        let is_known = |key: &String| matches!(key.as_str(), "state" | "older_than_s");
        if !filter.keys().all(is_known) {
            return refused("sessions can only be filtered by state and older_than_s");
        }
        let state = filter.get("state").map(|state| {
            let known = state.as_str().and_then(SessionLifecycle::parse);
            known.ok_or_else(|| {
                let mut states = SessionLifecycle::ALL.map(SessionLifecycle::as_str);
                states.sort_unstable();
                ApiError::unprocessable(format!("state must be one of {}", states.join(", ")))
            })
        });
        let older_than_s = finite_number(filter, "older_than_s")?;
        if older_than_s.is_none() && filter.contains_key("older_than_s") {
            return refused("older_than_s must be a finite number");
        }
        Ok(Self {
            state: state.transpose()?,
            older_than_s,
        })
    }

    fn takes(&self, status: &SessionStatus, now: f64) -> bool {
        if self
            .state
            .is_some_and(|state| state != status.lifecycle_state)
        {
            return false;
        }
        self.older_than_s.is_none_or(|age| {
            let stopped = status.stopped_at;
            stopped.is_some_and(|stopped| now - stopped >= age)
        })
    }
}

pub(super) async fn bulk_delete(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    body: JsonBody,
) -> Result<Response, ApiError> {
    if !state.authz.is_admin(&principal).await {
        return Err(ApiError::forbidden("insufficient role privileges"));
    }
    let body = body.object(BodyShape::Dict)?;
    let doomed = Doomed::read(&body)?;
    let now = state.clock.wall();
    // By tenant: a line of the audit log is about the sessions of one.
    let mut doomed_ids: IndexMap<Option<String>, Vec<String>> = IndexMap::new();
    for item in state.registry.list().await {
        let definition = &item.definition;
        let authz = &state.authz;
        let allowed = authz.can_mutate_session(&principal, definition, Capability::SessionDelete);
        if allowed.await && doomed.takes(&item.status, now) {
            let ids = doomed_ids.entry(definition.tenant_id.clone()).or_default();
            ids.push(definition.session_id.clone());
        }
    }
    let mut count = 0;
    for (tenant, ids) in doomed_ids {
        let mut deleted = Vec::new();
        let mut failure = None;
        for id in ids {
            match super::crud::remove(&state, &id).await {
                Ok(()) => deleted.push(id),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        // What was deleted before a failure was deleted all the same.
        if !deleted.is_empty() {
            let detail = json!({
                "count": deleted.len(),
                "filter": body.get("filter"),
            });
            Audit {
                action: "session.bulk_delete",
                principal: &principal.subject_id,
                tenant_id: principal.tenant_id.as_deref(),
                session_id: &deleted.join(","),
                session_tenant_id: tenant.as_deref(),
                source: &source,
                detail,
            }
            .record(&state)
            .await;
        }
        if let Some(error) = failure {
            return Err(error);
        }
        count += deleted.len();
    }
    Ok(json_response(StatusCode::OK, &json!({"deleted": count})))
}
