// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/api/keys` (Go `routes_apikeys.go`, Python `routes/api_keys.py`).
//!
//! The key is in the answer that creates it and nowhere else. A key's tenant
//! is its maker's: an admin of a tenant sees and withdraws only that tenant's
//! keys.

use std::collections::BTreeSet;

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get};
use serde_json::{json, Map, Value};

use super::python_int;
use crate::pycompat::{str_value, strip};
use crate::server::audit::{Audit, SourceIp};
use crate::server::pathvalidate::path_params;
use crate::server::{
    json_response, AdminPrincipal, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody,
    RouteGroup, SERVER_FAILED,
};
use crate::serverauth::{ApiKey, ApiKeyError, ApiKeyStore, Principal, Role};

/// The shortest life a key can be given, in seconds.
const MIN_LIFETIME_S: u64 = 60;

pub(super) fn routes(group: RouteGroup) -> RouteGroup {
    group
        .route("/api/keys", get(list).post(create))
        .route("/api/keys/{key_id}", delete(revoke))
}

/// The key a path names. Any text will do: a wrong one is only unknown.
struct KeyId(String);

impl<S: Send + Sync> FromRequestParts<S> for KeyId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        let id = params.iter().next().map(|(_, id)| id.to_owned());
        Ok(Self(id.unwrap_or_default()))
    }
}

fn store(state: &AppState) -> Result<&ApiKeyStore, ApiError> {
    let store = state.api_keys.as_deref();
    store
        .filter(|_| state.config.auth.api_keys_enabled)
        .ok_or_else(|| ApiError::forbidden("API key management is disabled"))
}

/// The tenant an admin is confined to.
fn tenant(principal: &Principal) -> Option<&str> {
    principal.tenant_id.as_deref().filter(|id| !id.is_empty())
}

/// What a caller may ask of a new key.
#[derive(Debug, PartialEq)]
struct NewKey {
    name: String,
    scopes: BTreeSet<String>,
    expires_in_s: Option<u64>,
}

impl NewKey {
    fn read(body: &Map<String, Value>) -> Result<Self, ApiError> {
        let name = body.get("name").map(str_value).unwrap_or_default();
        let name = strip(&name);
        if name.is_empty() {
            return Err(ApiError::unprocessable("name is required"));
        }
        let scopes = scopes(body)?;
        if body.contains_key("tenant_id") {
            return Err(ApiError::unprocessable(
                "tenant_id is server-assigned and cannot be supplied",
            ));
        }
        Ok(Self {
            name: name.to_owned(),
            scopes,
            expires_in_s: lifetime(body.get("expires_in_s"))?,
        })
    }
}

fn scopes(body: &Map<String, Value>) -> Result<BTreeSet<String>, ApiError> {
    let wanted = body
        .get("scopes")
        .ok_or_else(|| ApiError::unprocessable("scopes is required"))?;
    let wanted = wanted
        .as_array()
        .ok_or_else(|| ApiError::unprocessable("scopes must be a list of role scopes"))?;
    let scopes: BTreeSet<String> = wanted
        .iter()
        .map(|scope| strip(&str_value(scope)).to_owned())
        .filter(|scope| !scope.is_empty())
        .collect();
    if scopes.is_empty() {
        return Err(ApiError::unprocessable(
            "scopes must include at least one role scope",
        ));
    }
    let known = |scope: &str| Role::ALL.iter().any(|role| role.as_str() == scope);
    let unknown: Vec<&str> = scopes
        .iter()
        .map(String::as_str)
        .filter(|scope| !known(scope))
        .collect();
    if unknown.is_empty() {
        return Ok(scopes);
    }
    Err(ApiError::unprocessable(format!(
        "invalid role scopes: {} (allowed: admin, operator, viewer)",
        unknown.join(", ")
    )))
}

/// How long a key lives, in whole seconds; `None` for ever. Python takes
/// whatever `int()` does and fails on the rest, which here is refused.
fn lifetime(value: Option<&Value>) -> Result<Option<u64>, ApiError> {
    let seconds = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Bool(yes)) => Some(i64::from(*yes)),
        Some(Value::String(text)) => python_int(text),
        Some(Value::Number(number)) => python_int(&number.to_string()).or_else(|| {
            let seconds = number.as_f64().filter(|seconds| seconds.is_finite())?;
            // `int()` drops the fraction. The cast saturates.
            #[allow(clippy::cast_possible_truncation)]
            let seconds = seconds as i64;
            Some(seconds)
        }),
        Some(_) => None,
    };
    let seconds =
        seconds.ok_or_else(|| ApiError::unprocessable("expires_in_s must be an integer"))?;
    u64::try_from(seconds)
        .ok()
        .filter(|seconds| *seconds >= MIN_LIFETIME_S)
        .map(Some)
        .ok_or_else(|| ApiError::unprocessable(format!("expires_in_s must be >= {MIN_LIFETIME_S}")))
}

async fn create(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    body: JsonBody,
) -> Result<Response, ApiError> {
    // The reference reads the body before it asks who is calling.
    let body = body.object(BodyShape::Dict)?;
    if !state.authz.is_admin(&principal).await {
        return Err(ApiError::forbidden("admin role required"));
    }
    let keys = store(&state)?;
    let new = NewKey::read(&body)?;
    let made = match tenant(&principal) {
        Some(tenant) => keys.create_for_tenant(tenant, &new.name, new.scopes, new.expires_in_s),
        None => keys.create(&new.name, new.scopes, new.expires_in_s),
    };
    let (raw, key) = made.map_err(|error| match error {
        ApiKeyError::InvalidTenant => ApiError::unprocessable(error.to_string()),
        ApiKeyError::Random(_) => ApiError::internal("create_api_key", &error, SERVER_FAILED),
    })?;
    Audit {
        action: "api_key.create",
        principal: &principal.subject_id,
        session_id: "",
        source: &source,
        detail: json!({"key_id": key.key_id, "name": key.name, "tenant_id": key.tenant_id}),
    }
    .record(&state)
    .await;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "key": raw.expose(),
            "key_id": key.key_id,
            "name": key.name,
            "tenant_id": key.tenant_id,
            "scopes": key.scopes,
            "created_at": key.created_at,
            "expires_at": key.expires_at,
        }),
    ))
}

fn document(key: &ApiKey) -> Value {
    json!({
        "key_id": key.key_id,
        "name": key.name,
        "tenant_id": key.tenant_id,
        "scopes": key.scopes,
        "created_at": key.created_at,
        "expires_at": key.expires_at,
        "last_used_at": key.last_used_at,
        "revoked": key.revoked,
    })
}

async fn list(
    State(state): State<AppState>,
    principal: AdminPrincipal,
) -> Result<Response, ApiError> {
    let keys = store(&state)?;
    let keys = match tenant(&principal) {
        Some(tenant) => keys.list_keys_for_tenant(tenant),
        None => keys.list_keys(),
    };
    let keys: Vec<Value> = keys.iter().map(document).collect();
    Ok(json_response(StatusCode::OK, &keys.into()))
}

async fn revoke(
    State(state): State<AppState>,
    principal: AdminPrincipal,
    source: SourceIp,
    KeyId(key_id): KeyId,
) -> Result<Response, ApiError> {
    let keys = store(&state)?;
    let revoked = match tenant(&principal) {
        Some(tenant) => keys.revoke_for_tenant(&key_id, tenant),
        None => keys.revoke(&key_id),
    };
    if !revoked {
        return Err(ApiError::not_found(format!("unknown key: {key_id}")));
    }
    Audit {
        action: "api_key.revoke",
        principal: &principal.subject_id,
        session_id: "",
        source: &source,
        detail: json!({"key_id": key_id}),
    }
    .record(&state)
    .await;
    Ok(json_response(
        StatusCode::OK,
        &json!({"ok": true, "key_id": key_id}),
    ))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn read(body: Value) -> Result<NewKey, String> {
        let Value::Object(body) = body else {
            panic!("not an object")
        };
        NewKey::read(&body).map_err(|error| error.body()["detail"].as_str().unwrap().to_owned())
    }

    #[test]
    fn lifetimes_are_what_int_makes_of_them() {
        // uv run python -c "for v in (60, 60.9, '90', ' 1_00 ', 0, -1, True, 59.9): print(int(v))"
        for (sent, seconds) in [
            (json!(60), 60),
            (json!(60.9), 60),
            (json!("90"), 90),
            (json!(" 1_00 "), 100),
        ] {
            assert_eq!(lifetime(Some(&sent)).unwrap(), Some(seconds), "{sent}");
        }
        for short in [json!(0), json!(-1), json!(true), json!(59.9), json!("5")] {
            let error = lifetime(Some(&short)).unwrap_err();
            assert_eq!(
                error.body(),
                &json!({"detail": "expires_in_s must be >= 60"})
            );
        }
        for bad in [json!("soon"), json!([]), json!({}), json!("1.5")] {
            let error = lifetime(Some(&bad)).unwrap_err();
            assert_eq!(
                error.body(),
                &json!({"detail": "expires_in_s must be an integer"})
            );
        }
        assert_eq!(lifetime(None).unwrap(), None);
        assert_eq!(lifetime(Some(&Value::Null)).unwrap(), None);
    }

    fn any_json() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<f64>().prop_map(Value::from),
            "[a-z0-9_ .+-]{0,12}".prop_map(Value::from),
            prop::sample::select(vec!["admin", "viewer", " operator "]).prop_map(Value::from),
        ];
        leaf.prop_recursive(2, 8, 4, |inner| {
            prop::collection::vec(inner, 0..4).prop_map(Value::from)
        })
    }

    proptest! {
        #[test]
        fn what_is_accepted_is_usable(
            name in any_json(), scopes in any_json(), life in any_json(), tenant in any::<bool>(),
        ) {
            let mut body = json!({"name": name, "scopes": scopes, "expires_in_s": life});
            if tenant {
                body["tenant_id"] = Value::Null;
            }
            if let Ok(new) = read(body) {
                prop_assert!(!tenant);
                prop_assert!(!new.name.trim().is_empty());
                prop_assert!(!new.scopes.is_empty());
                prop_assert!(new.scopes.iter().all(|s| ["admin", "operator", "viewer"].contains(&s.as_str())));
                prop_assert!(new.expires_in_s.is_none_or(|s| s >= MIN_LIFETIME_S));
            }
        }
    }
}
