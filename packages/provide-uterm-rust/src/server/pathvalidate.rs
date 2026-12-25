// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ids in paths: their grammar, and the extractors that hold a route to it.

use std::sync::LazyLock;

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::request::Parts;
use regex::Regex;
use serde_json::json;

use super::error::{ApiError, Invalid};

/// The grammar of session, worker and profile ids.
pub const ID_PATTERN: &str = r"^[\w\-]+$";
/// The grammar of hijack ids.
pub const HIJACK_ID_PATTERN: &str = r"^[0-9a-f\-]{1,64}$";
/// Longest id accepted, in UTF-8 bytes. The reference has no limit.
pub const MAX_ID_BYTES: usize = 200;

/// Said of a bad id by the session, profile and tunnel routes.
const INVALID_PATH: &str = "invalid route path parameters";

// Both patterns are constants a test compiles; without one nothing matches.
static ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(ID_PATTERN).ok());
static HIJACK_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(HIJACK_ID_PATTERN).ok());

/// Whether `id` is a well-formed session, worker or profile id.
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

/// The path's one id, whatever the route calls it: `{session_id}`,
/// `{profile_id}`, `{tunnel_id}`. A malformed one is a 422 with a plain
/// `detail`, as the session routes answer.
///
/// For a path with several ids use [`PathIds`].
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

/// Every id in the path, by name; all of them well-formed.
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
        if params.iter().any(|(_, id)| !is_valid_id(id)) {
            return Err(ApiError::unprocessable(INVALID_PATH));
        }
        let ids = params.iter();
        Ok(Self(
            ids.map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
        ))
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
