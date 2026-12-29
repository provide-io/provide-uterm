// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Saved connection profiles.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};

use super::blocking;
use super::crud::not_created;
use super::{refuse_tenant, require_set_up};
use crate::pycompat::{str_value, strip, truthy};
use crate::server::audit::{Audit, SourceIp};
use crate::server::body::whole_number;
use crate::server::{
    json_response, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody, PathId, SERVER_FAILED,
};
use crate::serverconfig::{
    mount_prefix, ConfigValue, ConnectionProfile, FileProfileStore, ProfileError,
};

fn failed(error: &ProfileError) -> ApiError {
    match error {
        ProfileError::Invalid(error) => ApiError::unprocessable(error.to_string()),
        // These name the file.
        other => ApiError::internal("profile_store", other, SERVER_FAILED),
    }
}

/// Runs `call` on the profile store.
async fn stored<T: Send + 'static>(
    state: &AppState,
    call: impl FnOnce(&FileProfileStore) -> Result<T, ProfileError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = state.profiles.as_ref().map(Arc::clone).ok_or_else(|| {
        ApiError::detail(
            StatusCode::SERVICE_UNAVAILABLE,
            "profile store not available",
        )
    })?;
    let done = blocking("profile_store", move || call(&store)).await?;
    done.map_err(|error| failed(&error))
}

fn document(profile: &ConnectionProfile) -> Value {
    profile.to_value().to_json().unwrap_or_default()
}

fn answer(profile: &ConnectionProfile) -> Response {
    json_response(StatusCode::OK, &document(profile))
}

fn unknown(profile_id: &str) -> ApiError {
    ApiError::not_found(format!("unknown profile: {profile_id}"))
}

/// The profile of that id. One of another tenant is answered as one that is not
/// there.
async fn known(
    state: &AppState,
    principal: &AuthPrincipal,
    profile_id: &str,
) -> Result<ConnectionProfile, ApiError> {
    let id = profile_id.to_owned();
    let profile = stored(state, move |store| store.get_profile(&id)).await?;
    let profile = profile.ok_or_else(|| unknown(profile_id))?;
    if state.authz.profile_belongs(principal, &profile).await {
        Ok(profile)
    } else {
        Err(unknown(profile_id))
    }
}

async fn readable(
    state: &AppState,
    principal: &AuthPrincipal,
    profile_id: &str,
) -> Result<ConnectionProfile, ApiError> {
    let profile = known(state, principal, profile_id).await?;
    if state.authz.can_read_profile(principal, &profile).await {
        Ok(profile)
    } else {
        Err(ApiError::insufficient())
    }
}

async fn require_mutable(
    state: &AppState,
    principal: &AuthPrincipal,
    profile_id: &str,
) -> Result<(), ApiError> {
    let profile = known(state, principal, profile_id).await?;
    if state.authz.can_mutate_profile(principal, &profile).await {
        Ok(())
    } else {
        Err(ApiError::insufficient())
    }
}

pub(super) async fn list(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Response, ApiError> {
    let admin = state.authz.is_admin(&principal).await;
    let owner = (!admin).then(|| principal.subject_id.clone());
    let profiles = stored(&state, move |store| store.list_profiles(owner.as_deref())).await?;
    let mut shown = Vec::new();
    for profile in &profiles {
        let kind = profile.connector_type.as_str();
        if state.authz.can_use_connector(&principal, kind).await
            && state.authz.profile_belongs(&principal, profile).await
        {
            shown.push(document(profile));
        }
    }
    Ok(json_response(StatusCode::OK, &shown.into()))
}

pub(super) async fn read(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    Ok(answer(&readable(&state, &principal, &id).await?))
}

/// `prefix-` and twelve hex digits.
fn new_id(prefix: &str) -> String {
    let random = uuid::Uuid::new_v4().simple().to_string();
    let short: String = random.chars().take(12).collect();
    format!("{prefix}-{short}")
}

/// The profile a body describes, for whoever is saving it.
fn described(
    body: &Map<String, Value>,
    owner: &AuthPrincipal,
    now: f64,
) -> Result<ConnectionProfile, ApiError> {
    let given = |name: &str| body.get(name).filter(|value| truthy(value));
    let text = |name: &str| {
        let text = strip(&given(name).map(str_value)?).to_owned();
        (!text.is_empty()).then_some(text)
    };
    let or_default = |name: &str, default: &str| {
        let value = body.get(name).map(str_value);
        value.unwrap_or_else(|| default.to_owned())
    };
    let name = given("name").map_or_else(|| "Unnamed".to_owned(), str_value);
    let port = given("port").map(|_| whole_number(body, "port"));
    let tags = body.get("tags").and_then(Value::as_array);
    let tags = tags.map_or(&[][..], Vec::as_slice).iter().map(str_value);
    let tags: Vec<String> = tags
        .map(|tag| strip(&tag).to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();
    let profile = json!({
        "profile_id": new_id("profile"),
        "owner": owner.subject_id,
        "tenant_id": owner.tenant_id,
        "name": strip(&name),
        "connector_type": or_default("connector_type", "ssh"),
        "host": text("host"),
        "port": port.transpose()?.flatten(),
        "username": text("username"),
        "tags": tags,
        "input_mode": or_default("input_mode", "open"),
        "recording_enabled": given("recording_enabled").is_some(),
        "visibility": or_default("visibility", "private"),
        "created_at": now,
        "updated_at": now,
    });
    ConnectionProfile::from_value(&ConfigValue::from(&profile))
        .map_err(|error| ApiError::unprocessable(error.message()))
}

pub(super) async fn create(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let body = body.object(BodyShape::Dict)?;
    let kind = body.get("connector_type").map(str_value);
    let kind = kind.unwrap_or_default();
    if !state.authz.can_create_session(&principal).await
        || !state.authz.can_use_connector(&principal, &kind).await
    {
        return Err(ApiError::insufficient());
    }
    // None is of a kind that this refuses, so that whoever changes or opens one
    // need not be asked.
    require_set_up(&state, &principal, &kind).await?;
    refuse_tenant(&body)?;
    let profile = described(&body, &principal, state.clock.wall())?;
    let created = stored(&state, move |store| store.create_profile(profile)).await?;
    Ok(answer(&created))
}

pub(super) async fn update(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let body = body.object(BodyShape::Dict)?;
    require_mutable(&state, &principal, &id).await?;
    refuse_tenant(&body)?;
    // The store takes over the fields that may change and no others.
    let ConfigValue::Table(changes) = ConfigValue::from(&Value::Object(body)) else {
        return Err(ApiError::unprocessable("invalid request body"));
    };
    let name = id.clone();
    let updated = stored(&state, move |store| store.update_profile(&name, &changes)).await?;
    updated
        .map(|profile| answer(&profile))
        .ok_or_else(|| unknown(&id))
}

pub(super) async fn delete(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    require_mutable(&state, &principal, &id).await?;
    stored(&state, move |store| store.delete_profile(&id)).await?;
    Ok(json_response(StatusCode::OK, &json!({"ok": true})))
}

/// The definition of the session a profile opens. The password is the
/// caller's, for this session only: profiles hold none.
fn session_payload(
    profile: &ConnectionProfile,
    password: Option<&Value>,
    owner: &AuthPrincipal,
) -> (String, Map<String, Value>) {
    let mut connector = Map::new();
    if let Some(host) = profile.host.as_ref().filter(|host| !host.is_empty()) {
        connector.insert("host".to_owned(), host.as_str().into());
    }
    if let Some(port) = profile.port.filter(|port| *port != 0) {
        connector.insert("port".to_owned(), port.into());
    }
    let username = profile.username.as_ref();
    if let Some(username) = username.filter(|username| !username.is_empty()) {
        connector.insert("username".to_owned(), username.as_str().into());
    }
    if let Some(password) = password.filter(|password| truthy(password)) {
        connector.insert("password".to_owned(), password.clone());
    }
    let id = new_id("connect");
    let mut payload = Map::from_iter([
        ("session_id".to_owned(), json!(id)),
        ("display_name".to_owned(), json!(profile.name)),
        (
            "connector_type".to_owned(),
            json!(profile.connector_type.as_str()),
        ),
        ("connector_config".to_owned(), Value::Object(connector)),
        ("input_mode".to_owned(), json!(profile.input_mode.as_str())),
        ("tags".to_owned(), json!(profile.tags)),
        ("auto_start".to_owned(), json!(true)),
        ("ephemeral".to_owned(), json!(true)),
        ("visibility".to_owned(), json!("private")),
        ("owner".to_owned(), json!(owner.subject_id)),
        ("tenant_id".to_owned(), json!(owner.tenant_id)),
    ]);
    if profile.recording_enabled {
        payload.insert("recording_enabled".to_owned(), json!(true));
    }
    (id, payload)
}

pub(super) async fn connect(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(profile_id): PathId,
    source: SourceIp,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let body = body.object(BodyShape::Dict)?;
    let profile = readable(&state, &principal, &profile_id).await?;
    if !state.authz.can_create_session(&principal).await {
        return Err(ApiError::insufficient());
    }
    refuse_tenant(&body)?;
    let (id, payload) = session_payload(&profile, body.get("password"), &principal);
    let status = state.registry.create(payload).await;
    let status = status.map_err(|error| not_created(&id, &error))?;
    Audit {
        action: "session.create",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &id,
        session_tenant_id: principal.tenant_id.as_deref(),
        source: &source,
        detail: json!({"profile_id": profile_id}),
    }
    .record(&state)
    .await;
    let app = mount_prefix(&state.config.ui.app_path);
    let mut answer = Map::new();
    answer.insert("session_id".to_owned(), json!(id));
    answer.insert("url".to_owned(), json!(format!("{app}/session/{id}")));
    let status = serde_json::to_value(&status)
        .map_err(|error| ApiError::internal("encode_response", &error, SERVER_FAILED))?;
    if let Value::Object(status) = status {
        answer.extend(status);
    }
    Ok(json_response(StatusCode::OK, &Value::Object(answer)))
}
