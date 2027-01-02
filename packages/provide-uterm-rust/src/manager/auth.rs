// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bearer-token authentication for the manager API.
//!
//! The operator token authorizes everything. A worker holds a token derived
//! from the fleet secret and its own agent id, which authorizes only that
//! agent's two self-report routes.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::percent_decode_str;
use serde_json::json;
use sha2::Sha256;
use subtle::ConstantTimeEq;

use super::app::ManagerError;
use super::config::{Environment, ManagerConfig};
use super::http::{error_response, query_param};
use super::log;
use super::sockets::Opening;

/// Set to `1`, `true` or `yes` to run unauthenticated on a routable address.
pub const ALLOW_UNAUTH_ENV_VAR: &str = "UTERM_MANAGER_ALLOW_UNAUTHENTICATED";

/// `0.0.0.0` is deliberately absent: it binds every interface.
const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "::1"];

/// The token of worker `agent_id`: `"sha256="` and the hex HMAC-SHA256 of the
/// id under the fleet secret. One-way, so a worker cannot derive another's.
#[must_use]
pub fn derive_agent_token(secret: &str, agent_id: &str) -> String {
    // HMAC takes a key of any length, so the error arm is never taken; an
    // empty token would authorize nobody.
    Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_or_else(
        |_| String::new(),
        |mut mac| {
            mac.update(agent_id.as_bytes());
            format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
        },
    )
}

/// The agent a worker self-report request speaks for, or `None` when the
/// route is not one a worker token may use.
#[must_use]
pub fn extract_self_report_agent_id<'a>(path: &'a str, method: &str) -> Option<&'a str> {
    if method != "POST" {
        return None;
    }
    let (agent_id, action) = path.strip_prefix("/agent/")?.split_once('/')?;
    (!agent_id.is_empty() && matches!(action, "status" | "register")).then_some(agent_id)
}

/// Whether `host` only accepts local connections.
#[must_use]
pub fn is_loopback_bind(host: &str) -> bool {
    LOOPBACK_HOSTS.contains(&host.trim().to_lowercase().as_str())
}

/// What a request presents for authentication.
#[derive(Debug, PartialEq, Eq)]
pub enum RequestToken {
    /// The token, empty when none was sent.
    Presented(String),
    /// A CORS preflight, which carries no credentials.
    PassThrough,
}

/// Reads the token of a request: the `token` query parameter of a WebSocket
/// upgrade, else a bearer `Authorization` header, else `X-Api-Token`.
#[must_use]
pub fn extract_request_token<B>(request: &axum::http::Request<B>) -> RequestToken {
    let headers = request.headers();
    let text = |name: header::HeaderName| {
        headers
            .get(name)
            .map_or(Cow::Borrowed(""), |v| String::from_utf8_lossy(v.as_bytes()))
    };
    if text(header::UPGRADE).eq_ignore_ascii_case("websocket") {
        let token = query_param(request.uri().query().unwrap_or_default(), "token");
        return RequestToken::Presented(token.unwrap_or_default().trim().to_owned());
    }
    if request.method() == Method::OPTIONS {
        return RequestToken::PassThrough;
    }
    let authorization = text(header::AUTHORIZATION);
    let token = match authorization.strip_prefix("Bearer ") {
        Some(token) => token.trim().to_owned(),
        None => text(header::HeaderName::from_static("x-api-token"))
            .trim()
            .to_owned(),
    };
    RequestToken::Presented(token)
}

/// Who may reach which route.
#[derive(Clone, Default)]
pub struct AuthPolicy {
    /// Token that authorizes every route.
    pub token: String,
    /// Fleet token accepted as is on the self-report routes.
    pub worker_token: Option<String>,
    /// Secret the per-agent tokens are derived from.
    pub worker_secret: Option<String>,
    /// Refuse [`Self::worker_token`] even where it would be accepted.
    pub enforce_per_agent: bool,
    /// Paths that need no token.
    pub public_paths: BTreeSet<String>,
    /// Path prefixes that need no token.
    pub public_prefixes: Vec<String>,
}

/// No token is printed.
impl fmt::Debug for AuthPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthPolicy")
            .field("worker_token", &self.worker_token.is_some())
            .field("worker_secret", &self.worker_secret.is_some())
            .field("enforce_per_agent", &self.enforce_per_agent)
            .field("public_paths", &self.public_paths)
            .field("public_prefixes", &self.public_prefixes)
            .finish_non_exhaustive()
    }
}

fn same(provided: &str, expected: &str) -> bool {
    provided.as_bytes().ct_eq(expected.as_bytes()).into()
}

impl AuthPolicy {
    /// Whether `path` needs no token.
    #[must_use]
    pub fn is_public_path(&self, path: &str) -> bool {
        self.public_paths.contains(path) || self.public_prefixes.iter().any(|p| path.starts_with(p))
    }

    /// Whether `provided` authorizes `method path`. `path` is decoded.
    #[must_use]
    pub fn is_authorized(&self, provided: &str, path: &str, method: &str) -> bool {
        // An unset operator token must not be matched by a missing one.
        if !self.token.is_empty() && same(provided, &self.token) {
            return true;
        }
        let Some(agent_id) = extract_self_report_agent_id(path, method) else {
            return false;
        };
        let derived = self
            .worker_secret
            .as_deref()
            .is_some_and(|secret| same(provided, &derive_agent_token(secret, agent_id)));
        let fleet = !self.enforce_per_agent
            && self
                .worker_token
                .as_deref()
                .is_some_and(|token| same(provided, token));
        derived || fleet
    }
}

fn decoded_path(uri: &Uri) -> Cow<'_, str> {
    percent_decode_str(uri.path()).decode_utf8_lossy()
}

/// Middleware refusing a request its token does not authorize.
pub(super) async fn require_token(
    State(policy): State<Arc<AuthPolicy>>,
    request: Request,
    next: Next,
) -> Response {
    let allowed = {
        let path = decoded_path(request.uri());
        policy.is_public_path(&path)
            || match extract_request_token(&request) {
                RequestToken::PassThrough => true,
                RequestToken::Presented(token) => {
                    policy.is_authorized(&token, &path, request.method().as_str())
                }
            }
    };
    if allowed {
        return next.run(request).await;
    }
    let (mut parts, _) = request.into_parts();
    match Opening::read(&mut parts) {
        Ok(socket) => socket.refuse(),
        Err(_) => error_response(StatusCode::UNAUTHORIZED, "Unauthorized"),
    }
}

/// Whether somebody said that anybody may use the manager without a token.
fn opted_out(environment: &Environment) -> bool {
    let value = environment.get(ALLOW_UNAUTH_ENV_VAR).to_lowercase();
    matches!(value.as_str(), "1" | "true" | "yes")
}

/// Whether being on this machine is all it takes: no token is set, and nobody
/// said that others may come.
pub(super) fn admits_anybody_here(config: &ManagerConfig, environment: &Environment) -> bool {
    environment.get(&config.auth_token_env_var).is_empty() && !opted_out(environment)
}

/// Builds the policy the configuration asks for, or `None` when the manager
/// runs unauthenticated: on a loopback bind, or by explicit opt-out.
///
/// # Errors
///
/// [`ManagerError::AuthTokenRequired`] on a routable bind with no token.
pub fn setup_auth(
    config: &ManagerConfig,
    environment: &Environment,
) -> Result<Option<AuthPolicy>, ManagerError> {
    let token_var = &config.auth_token_env_var;
    let token = environment.get(token_var);
    if token.is_empty() {
        let reason = if opted_out(environment) {
            "explicit_opt_out"
        } else if is_loopback_bind(&config.host) {
            "loopback_bind"
        } else {
            return Err(ManagerError::AuthTokenRequired {
                host: config.host.clone(),
                token_var: token_var.clone(),
            });
        };
        log::warn(
            "api_token_auth_disabled",
            json!({"hint": format!("Set {token_var} to enable"), "reason": reason, "bind_host": config.host}),
        );
        return Ok(None);
    }
    let worker_token = Some(environment.get(config.worker_token_var())).filter(|t| !t.is_empty());
    log::info(
        "api_token_auth_enabled",
        json!({
            "per_agent_scoped": worker_token.is_some(),
            "per_agent_enforced": config.enforce_per_agent_worker_token,
        }),
    );
    Ok(Some(AuthPolicy {
        token,
        worker_secret: worker_token.clone(),
        worker_token,
        enforce_per_agent: config.enforce_per_agent_worker_token,
        public_paths: config.auth_public_paths.iter().cloned().collect(),
        public_prefixes: config.auth_public_prefixes.clone(),
    }))
}
