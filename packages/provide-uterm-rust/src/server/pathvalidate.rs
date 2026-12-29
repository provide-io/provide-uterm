// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ids in paths: their grammar, and the extractors that hold a route to it.

use std::sync::LazyLock;

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::request::Parts;
use regex::Regex;
use serde_json::json;

use super::error::{ApiError, Invalid};

/// The grammar of session and worker ids.
pub const ID_PATTERN: &str = r"^[\w\-]+$";
/// The grammar of hijack ids.
pub const HIJACK_ID_PATTERN: &str = r"^[0-9a-f\-]{1,64}$";
/// Longest id accepted, in UTF-8 bytes. The reference has no limit.
pub const MAX_ID_BYTES: usize = 200;
/// Longest id that the server makes, in the reference's shared route table
/// (`api_routes.py`).
pub const MAX_ROUTE_ID_BYTES: usize = 64;

/// Said of a bad id by the routes of the shared table.
const INVALID_PATH: &str = "invalid route path parameters";

/// Python's `\w` and `-`, as the reference's table has it for a session. Unlike
/// [`ID_PATTERN`] it takes no combining mark.
const ROUTE_SESSION_ID_PATTERN: &str = r"\A[\p{L}\p{N}_\-]{1,200}\z";

// The patterns are constants a test compiles; without one nothing matches.
static SESSION_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(ROUTE_SESSION_ID_PATTERN).ok());
static ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(ID_PATTERN).ok());
static HIJACK_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(HIJACK_ID_PATTERN).ok());

/// Whether `id` is what the shared route table takes for the parameter `name`.
///
/// A session is named by a person: 1 to 200 letters and digits of any script,
/// `_` and `-`. Every other id is one the server makes: 1 to 64 of
/// `[A-Za-z0-9_-]`.
#[must_use]
pub fn is_valid_route_id(name: &str, id: &str) -> bool {
    if name == "session_id" {
        return SESSION_ID.as_ref().is_some_and(|regex| regex.is_match(id));
    }
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    (1..=MAX_ROUTE_ID_BYTES).contains(&id.len()) && id.bytes().all(plain)
}

/// Whether `id` is a well-formed session or worker id.
#[must_use]
pub fn is_valid_id(id: &str) -> bool {
    id.len() <= MAX_ID_BYTES && ID.as_ref().is_some_and(|regex| regex.is_match(id))
}

/// Whether `id` is a well-formed hijack id.
#[must_use]
pub fn is_valid_hijack_id(id: &str) -> bool {
    HIJACK_ID.as_ref().is_some_and(|regex| regex.is_match(id))
}

/// What the bridge routes say of a path parameter that breaks its pattern.
#[must_use]
pub fn invalid_path_param(name: &str, value: &str, pattern: &str) -> Invalid {
    Invalid {
        kind: "string_pattern_mismatch",
        loc: vec!["path".into(), name.into()],
        msg: format!("String should match pattern '{pattern}'"),
        input: value.into(),
        ctx: Some(json!({"pattern": pattern})),
    }
}

/// The worker and hijack ids among `params` that are malformed.
pub(super) fn invalid_worker_params(params: &RawPathParams) -> Vec<Invalid> {
    params
        .iter()
        .filter_map(|(name, value)| match name {
            "worker_id" if !is_valid_id(value) => Some(invalid_path_param(name, value, ID_PATTERN)),
            "hijack_id" if !is_valid_hijack_id(value) => {
                Some(invalid_path_param(name, value, HIJACK_ID_PATTERN))
            }
            _ => None,
        })
        .collect()
}

/// The decoded path parameters of a request. A path that is not UTF-8 once
/// decoded is refused.
pub(super) async fn path_params<S: Send + Sync>(
    parts: &mut Parts,
    state: &S,
) -> Result<RawPathParams, ApiError> {
    RawPathParams::from_request_parts(parts, state)
        .await
        .map_err(|_| ApiError::unprocessable(INVALID_PATH))
}

fn param(params: &RawPathParams, name: &str) -> Option<String> {
    params
        .iter()
        .find_map(|(key, value)| (key == name).then(|| value.to_owned()))
}

/// The one id in the path of a route the reference keeps in its shared table:
/// `/api/sessions/…`, `/api/profiles/…`, `/api/tunnels/…`. One that is not
/// [`is_valid_route_id`] is a 422 with a plain `detail`.
///
/// For a path with several ids use [`PathIds`]; for a session route outside
/// the table, [`SessionId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathId(pub String);

impl<S: Send + Sync> FromRequestParts<S> for PathId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let ids = PathIds::from_request_parts(parts, state).await?;
        let first = ids.0.into_iter().next();
        first
            .map(|(_, id)| Self(id))
            .ok_or_else(|| ApiError::unprocessable(INVALID_PATH))
    }
}

/// Every id in the path of a route in the shared table, by name; all of them
/// [`is_valid_route_id`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathIds(Vec<(String, String)>);

impl PathIds {
    /// The id called `name`.
    ///
    /// # Errors
    ///
    /// A 422 when the route has no such parameter.
    pub fn get(&self, name: &str) -> Result<&str, ApiError> {
        self.0
            .iter()
            .find_map(|(key, id)| (key == name).then_some(id.as_str()))
            .ok_or_else(|| ApiError::unprocessable(INVALID_PATH))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for PathIds {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        if params.iter().any(|(name, id)| !is_valid_route_id(name, id)) {
            return Err(ApiError::unprocessable(INVALID_PATH));
        }
        let ids = params.iter();
        Ok(Self(
            ids.map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
        ))
    }
}

/// The one id in the path of a session route that is not in the shared table:
/// the pages, the previous sessions, the revocation of viewers. A malformed one
/// is a 422 with a list, as `FastAPI` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionId(pub String);

impl<S: Send + Sync> FromRequestParts<S> for SessionId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        let (name, id) = params.iter().next().unwrap_or_default();
        if is_valid_id(id) {
            Ok(Self(id.to_owned()))
        } else {
            Err(ApiError::invalid(&[invalid_path_param(
                name, id, ID_PATTERN,
            )]))
        }
    }
}

/// The `{worker_id}` of a `/worker`, `/ws` or `/tunnel` route. A malformed one
/// is a 422 with a list, as the bridge routes answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerId(pub String);

impl<S: Send + Sync> FromRequestParts<S> for WorkerId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        let invalid = invalid_worker_params(&params);
        match param(&params, "worker_id") {
            Some(id) if invalid.is_empty() => Ok(Self(id)),
            Some(_) => Err(ApiError::invalid(&invalid)),
            None => Err(ApiError::unprocessable(INVALID_PATH)),
        }
    }
}

/// The `{worker_id}` and `{hijack_id}` of a `/worker/…/hijack/…` route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HijackPath {
    /// The worker.
    pub worker_id: String,
    /// The lease.
    pub hijack_id: String,
}

impl<S: Send + Sync> FromRequestParts<S> for HijackPath {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let WorkerId(worker_id) = WorkerId::from_request_parts(parts, state).await?;
        let params = path_params(parts, state).await?;
        let hijack_id = param(&params, "hijack_id");
        hijack_id
            .map(|hijack_id| Self {
                worker_id,
                hijack_id,
            })
            .ok_or_else(|| ApiError::unprocessable(INVALID_PATH))
    }
}
