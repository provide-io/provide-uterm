// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Listing sessions, and deleting many.

use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use serde_json::{json, Map, Value};

use crate::pycompat::{str_value, strip};
use crate::server::audit::{Audit, SourceIp};
use crate::server::{
    json_of, json_response, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody, QueryParams,
    SessionStatus,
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
    for item in state.registry.list().await {
        let readable = state.authz.can_read_session(&principal, &item.definition);
        if readable.await && filter.keeps(&item.status) {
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
    state: Option<String>,
    older_than_s: Option<f64>,
}

impl Doomed {
    /// Reads a `filter`. An absent or empty one takes every session.
    fn read(filter: Option<&Value>) -> Result<Self, ApiError> {
        let empty = Map::new();
        let filter = match filter {
            None => &empty,
            Some(Value::Object(filter)) => filter,
            Some(_) => return Err(ApiError::unprocessable("filter must be an object")),
        };
        let state = filter.get("state").map(str_value).unwrap_or_default();
        let state = strip(&state);
        let older_than_s = match filter.get("older_than_s") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => Some(number.as_f64()),
            Some(Value::String(text)) => Some(strip(text).parse().ok()),
            Some(_) => Some(None),
        };
        let older_than_s = older_than_s
            .map(|seconds| {
                // NaN compares false with every age, which would take them all.
                seconds
                    .filter(|seconds: &f64| seconds.is_finite())
                    .ok_or_else(|| ApiError::unprocessable("older_than_s must be a finite number"))
            })
            .transpose()?;
        Ok(Self {
            state: (!state.is_empty()).then(|| state.to_owned()),
            older_than_s,
        })
    }

    fn takes(&self, status: &SessionStatus, now: f64) -> bool {
        let state = self.state.as_ref();
        if state.is_some_and(|state| state != status.lifecycle_state.as_str()) {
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
    let filter = body.get("filter");
    let doomed = Doomed::read(filter)?;
    let now = state.clock.wall();
    let mut ids = Vec::new();
    for item in state.registry.list().await {
        let definition = &item.definition;
        let authz = &state.authz;
        let allowed = authz.can_mutate_session(&principal, definition, Capability::SessionDelete);
        if allowed.await && doomed.takes(&item.status, now) {
            ids.push(definition.session_id.clone());
        }
    }
    let mut failure = None;
    let mut deleted = Vec::new();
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
            "filter": filter.cloned().unwrap_or_else(|| json!({})),
        });
        Audit {
            action: "session.bulk_delete",
            principal: &principal.subject_id,
            session_id: &deleted.join(","),
            source: &source,
            detail,
        }
        .record(&state)
        .await;
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(json_response(
            StatusCode::OK,
            &json!({"deleted": deleted.len()}),
        )),
    }
}
