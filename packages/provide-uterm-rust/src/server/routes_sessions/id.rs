// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The ids of the session and profile routes.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::server::{ApiError, PathId};

/// Longest id, in characters.
const MAX_CHARS: usize = 64;

fn is_route_id(id: &str) -> bool {
    let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-');
    (1..=MAX_CHARS).contains(&id.len()) && id.bytes().all(plain)
}

/// The path's one id by the reference's shared route table: `[A-Za-z0-9_-]`,
/// at most 64 of them. Narrower than [`PathId`], which is the rule of the
/// pages and the previous sessions.
#[derive(Debug, Clone)]
pub(in crate::server) struct RouteId(pub(in crate::server) String);

impl<S: Send + Sync> FromRequestParts<S> for RouteId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let PathId(id) = PathId::from_request_parts(parts, state).await?;
        if is_route_id(&id) {
            Ok(Self(id))
        } else {
            Err(ApiError::unprocessable("invalid route path parameters"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_route_id;

    #[test]
    fn the_shared_tables_grammar() {
        assert!(is_route_id(&"a".repeat(64)) && is_route_id("A-z_09"));
        for id in [
            "",
            &"a".repeat(65),
            "a.b",
            "\u{e9}",
            "a\n",
            "a/b",
            "\u{661}",
        ] {
            assert!(!is_route_id(id), "{id:?}");
        }
    }
}
