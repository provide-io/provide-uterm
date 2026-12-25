// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Quick connect, and making, rotating and revoking tunnels.

use std::sync::Arc;

use axum::extract::{FromRequestParts, State};
use axum::http::header::HOST;
use axum::http::request::Parts;
use axum::http::uri::Authority;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{json, Map, Value};

use super::audit::audit;
use super::frame::integer;
use super::share::Credentials;
use crate::pycompat::{str_value, strip, truthy};
use crate::server::error::{json_response, ApiError, SERVER_FAILED, SESSION_FAILED};
use crate::server::{AppState, AuthPrincipal, BodyShape, JsonBody, PathId};
use crate::serverauth::{assert_session_egress_allowed, SystemResolver};
use crate::serverconfig::{mount_prefix, ConnectorConfig, SessionDefinition};
use crate::tunnel::{generate_token, hash_token, InvitePair, InviteRequest, TokenRecord};

/// The settings of a quick connect that are the session's, not the connector's.
const SESSION_KEYS: [&str; 9] = [
    "connector_type",
    "display_name",
    "input_mode",
    "tags",
    "auto_start",
    "visibility",
    "owner",
    "recording_enabled",
    "ephemeral",
];
/// Connector settings that never reach the session's record.
const SECRET_KEYS: [&str; 4] = ["password", "passphrase", "secret", "token"];
/// What stands there instead.
const SCRUBBED: &str = "***";
/// The longest id the token routes take.
const MAX_TUNNEL_ID: usize = 64;
/// The shortest life of a tunnel's tokens, in seconds.
const MIN_TTL_S: i64 = 60;
/// The longest, in multiples of the configured one.
const MAX_TTL_FACTOR: i64 = 24;

/// Text the way the reference reads it: `str(value)`, stripped.
fn text(value: &Value) -> String {
    strip(&str_value(value)).to_owned()
}

/// `str(payload.get("display_name") or fallback).strip()`.
fn display_name(payload: &Map<String, Value>, fallback: &str) -> String {
    let given = payload.get("display_name").filter(|name| truthy(name));
    given.map_or_else(|| fallback.to_owned(), text)
}

fn new_id(prefix: &str) -> Result<String, ApiError> {
    let mut random = [0; 6];
    getrandom::getrandom(&mut random)
        .map_err(|error| ApiError::internal("random_id", &error, SERVER_FAILED))?;
    Ok(format!("{prefix}-{}", hex::encode(random)))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

/// `POST /api/connect`: a private session of the caller's that starts at once.
pub(super) async fn quick_connect(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    caller: Credentials,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let payload = body.object(BodyShape::Dict)?;
    if !state.authz.can_create_session(&principal).await {
        return Err(ApiError::insufficient());
    }
    let given =
        |key: &str, default: &str| payload.get(key).map_or_else(|| default.to_owned(), text);
    let connector_type = given("connector_type", "ssh");
    let mut name = display_name(&payload, &connector_type);
    if name.is_empty() {
        name.clone_from(&connector_type);
    }
    let tags = payload.get("tags").and_then(Value::as_array);
    let tags: Vec<String> = tags
        .map(|tags| tags.iter().map(text).filter(|tag| !tag.is_empty()))
        .map(Iterator::collect)
        .unwrap_or_default();
    let session_id = new_id("connect")?;
    let connector = payload
        .iter()
        .filter(|(key, _)| !SESSION_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()));
    let connector = ConnectorConfig(connector.collect());
    let scrubbed: Map<String, Value> = connector
        .iter()
        .map(|(key, value)| {
            let secret = SECRET_KEYS.contains(&key.as_str());
            let value = if secret {
                SCRUBBED.into()
            } else {
                value.clone()
            };
            (key.clone(), value)
        })
        .collect();
    let mut session = object(json!({
        "session_id": session_id,
        "display_name": name,
        "connector_type": connector_type,
        "connector_config": scrubbed,
        "input_mode": given("input_mode", "open"),
        "tags": tags,
        "auto_start": true,
        "ephemeral": true,
        "visibility": "private",
        "owner": principal.subject_id,
    }));
    if payload.get("recording_enabled").is_some_and(truthy) {
        session.insert("recording_enabled".to_owned(), true.into());
    }
    let block_private = state.config.security.block_private_connector_targets;
    assert_session_egress_allowed(&connector_type, &connector, block_private, &SystemResolver)
        .await
        .map_err(|error| ApiError::unprocessable(error.to_string()))?;
    let created = state.registry.create(session).await;
    let status = created.map_err(|error| ApiError::from_registry(&session_id, &error))?;
    let detail = json!({"connector_type": connector_type, "ephemeral": true});
    audit("session.create", &principal, &session_id, &caller, &detail);
    let app = mount_prefix(&state.config.ui.app_path);
    let mut answer = object(json!({
        "session_id": session_id,
        "url": format!("{app}/session/{session_id}"),
    }));
    let status = serde_json::to_value(&status)
        .map_err(|error| ApiError::internal("encode_session", &error, SESSION_FAILED))?;
    answer.extend(object(status));
    Ok(json_response(StatusCode::OK, &Value::Object(answer)))
}

/// Where clients reach this server: as configured, or as the request did.
fn base_url(state: &AppState, headers: &HeaderMap) -> String {
    let server = &state.config.server;
    let configured = server.public_base_url.trim_end_matches('/');
    if !configured.is_empty() {
        return configured.to_owned();
    }
    // The client writes this header, and the URL goes only back to it.
    let host = headers.get(HOST).and_then(|host| host.to_str().ok());
    let host = host
        .and_then(|host| host.parse::<Authority>().ok())
        .filter(|host| !host.as_str().contains('@'));
    match host {
        Some(host) => format!("http://{host}"),
        None => format!("http://{}:{}", server.host, server.port),
    }
}

/// A tunnel's three tokens. Only their hashes are stored.
struct Tokens {
    worker: String,
    share: String,
    control: String,
}

impl Tokens {
    fn generate() -> Result<Self, ApiError> {
        let token = || {
            generate_token()
                .map_err(|error| ApiError::internal("generate_token", &error, SERVER_FAILED))
        };
        Ok(Self {
            worker: token()?,
            share: token()?,
            control: token()?,
        })
    }
}

/// Stores a tunnel's tokens in place of any others and issues their invites.
fn publish(
    state: &AppState,
    id: &str,
    tokens: &Tokens,
    tunnel_type: &str,
    ttl_s: i64,
    caller: &Credentials,
) -> Result<(InvitePair, f64), ApiError> {
    let now = state.clock.wall();
    // Reason: seconds of a lifetime are far below 2^52.
    #[allow(clippy::cast_precision_loss)]
    let expires_at = now + ttl_s as f64;
    let bound = state.config.tunnel.ip_binding;
    let issued_ip = bound.then(|| caller.source_ip());
    let record = TokenRecord {
        worker_token_hash: hash_token(&tokens.worker),
        share_token_hash: hash_token(&tokens.share),
        control_token_hash: hash_token(&tokens.control),
        created_at: now,
        expires_at,
        issued_ip: issued_ip.clone(),
        tunnel_type: tunnel_type.to_owned(),
        share_page: share_page(tunnel_type).to_owned(),
    };
    state.tunnels.put_token(id, record);
    state.tunnels.discard_invites_for_session(id);
    let invites = state.tunnels.issue_invites(InviteRequest {
        session_id: id,
        share_token: &tokens.share,
        control_token: &tokens.control,
        tunnel_expires_at: expires_at,
        now,
        issued_ip: issued_ip.as_deref(),
    });
    match invites {
        Ok(invites) => Ok((invites, expires_at)),
        Err(error) => {
            // Tokens nobody was given are of no use.
            state.tunnels.delete_token(id);
            Err(ApiError::internal("issue_invites", &error, SERVER_FAILED))
        }
    }
}

fn share_page(tunnel_type: &str) -> &'static str {
    if tunnel_type == "http" {
        "inspect"
    } else {
        "session"
    }
}

/// The part of the answer that tells the caller how to use the tunnel.
fn links(base: &str, id: &str, tokens: &Tokens, invites: &InvitePair, expires_at: f64) -> Value {
    let socket = base.replacen("http://", "ws://", 1);
    let socket = socket.replacen("https://", "wss://", 1);
    json!({
        "ws_endpoint": format!("{socket}/tunnel/{id}"),
        "worker_token": tokens.worker,
        "share_url": format!("{base}/s/{id}?invite={}", invites.share),
        "control_url": format!("{base}/s/{id}?invite={}", invites.control),
        "expires_at": expires_at,
    })
}

/// How long the tokens live: what was asked for, within bounds.
fn ttl(state: &AppState, asked: Option<&Value>) -> Result<i64, ApiError> {
    let default = state.config.tunnel.token_ttl_s;
    let asked = match asked {
        None => default,
        // The reference answers a 500 here.
        Some(asked) => {
            integer(asked).ok_or_else(|| ApiError::unprocessable("ttl_s must be an integer"))?
        }
    };
    let longest = default.saturating_mul(MAX_TTL_FACTOR);
    Ok(asked.min(longest).max(MIN_TTL_S))
}

/// `POST /api/tunnels`: a session for a tunnel agent to serve, and its tokens.
pub(super) async fn create_tunnel(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    caller: Credentials,
    headers: HeaderMap,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let payload = body.object(BodyShape::Dict)?;
    if !state.authz.can_create_session(&principal).await {
        return Err(ApiError::insufficient());
    }
    let tunnel_type = payload
        .get("tunnel_type")
        .map_or_else(|| "terminal".to_owned(), text);
    let name = display_name(&payload, "tunnel");
    let ttl_s = ttl(&state, payload.get("ttl_s"))?;
    let id = new_id("tunnel")?;
    let tokens = Tokens::generate()?;
    // Private and the caller's own: everybody else needs an invite.
    let session = object(json!({
        "session_id": id,
        "display_name": name,
        "connector_type": "websocket",
        "connector_config": {"tunnel_type": tunnel_type},
        "input_mode": "open",
        "auto_start": false,
        "ephemeral": true,
        "owner": principal.subject_id,
        "visibility": "private",
        "recording_enabled": true,
    }));
    let created = state.registry.create_internal(session).await;
    created.map_err(|error| ApiError::from_registry(&id, &error))?;
    let published = publish(&state, &id, &tokens, &tunnel_type, ttl_s, &caller);
    let (invites, expires_at) = match published {
        Ok(published) => published,
        Err(refusal) => {
            if let Err(error) = state.registry.delete(&id).await {
                crate::server::log_warn(&format!(
                    "tunnel_session_leaked session_id={id} error={error}"
                ));
            }
            return Err(refusal);
        }
    };
    let detail = json!({"tunnel_type": tunnel_type, "ttl_s": ttl_s});
    audit("tunnel.create", &principal, &id, &caller, &detail);
    let mut answer = object(json!({
        "tunnel_id": id,
        "display_name": name,
        "tunnel_type": tunnel_type,
    }));
    let base = base_url(&state, &headers);
    answer.extend(object(links(&base, &id, &tokens, &invites, expires_at)));
    Ok(json_response(StatusCode::OK, &Value::Object(answer)))
}

/// Lets only an admin or the session's owner at its tokens.
async fn require_owner(
    state: &AppState,
    principal: &AuthPrincipal,
    session: &Arc<SessionDefinition>,
) -> Result<(), ApiError> {
    let allowed =
        state.authz.is_admin(principal).await || state.authz.is_owner(principal, session).await;
    if allowed {
        Ok(())
    } else {
        Err(ApiError::insufficient())
    }
}

/// The `{tunnel_id}` of the token routes. They are in the reference's shared
/// route registry, whose ids are ASCII and at most 64 long, unlike the ids of
/// other routes.
pub(super) struct TunnelId(String);

impl<S: Send + Sync> FromRequestParts<S> for TunnelId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let PathId(id) = PathId::from_request_parts(parts, state).await?;
        if id.is_ascii() && id.len() <= MAX_TUNNEL_ID {
            Ok(Self(id))
        } else {
            Err(ApiError::unprocessable("invalid route path parameters"))
        }
    }
}

/// `DELETE /api/tunnels/{tunnel_id}/tokens`. A tunnel that is gone has no
/// tokens left to revoke, which is fine.
pub(super) async fn revoke_tokens(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    TunnelId(id): TunnelId,
    caller: Credentials,
) -> Result<Response, ApiError> {
    if let Some(session) = state.registry.definition(&id).await {
        require_owner(&state, &principal, &session).await?;
    }
    state.tunnels.delete_token(&id);
    state.tunnels.discard_invites_for_session(&id);
    let action = "tunnel.tokens.revoke";
    audit(action, &principal, &id, &caller, &json!({}));
    let answer = json!({"ok": true, "session_id": id});
    Ok(json_response(StatusCode::OK, &answer))
}

/// `POST /api/tunnels/{tunnel_id}/tokens/rotate`.
pub(super) async fn rotate_tokens(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    TunnelId(id): TunnelId,
    caller: Credentials,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = state.registry.definition(&id).await;
    let session = session.ok_or_else(|| ApiError::unknown_session(&id))?;
    require_owner(&state, &principal, &session).await?;
    let old = state.tunnels.get_token(&id);
    let old = old.ok_or_else(|| ApiError::not_found(format!("no tunnel tokens for {id}")))?;
    let tokens = Tokens::generate()?;
    let ttl_s = state.config.tunnel.token_ttl_s;
    let (invites, expires_at) = publish(&state, &id, &tokens, &old.tunnel_type, ttl_s, &caller)?;
    let action = "tunnel.tokens.rotate";
    audit(action, &principal, &id, &caller, &json!({}));
    let mut answer = object(json!({"tunnel_id": id}));
    let base = base_url(&state, &headers);
    answer.extend(object(links(&base, &id, &tokens, &invites, expires_at)));
    Ok(json_response(StatusCode::OK, &Value::Object(answer)))
}
