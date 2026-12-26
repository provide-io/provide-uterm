// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Assembles the manager and its HTTP interface.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::middleware::{from_fn, from_fn_with_state};
use axum::Router;
use serde_json::json;

use super::auth::{admits_anybody_here, require_token, setup_auth, ALLOW_UNAUTH_ENV_VAR};
use super::config::{ConfigError, ManagerConfig};
use super::core::{AgentManager, ManagerOptions};
use super::foreign_pages::{refuse_foreign_pages, ForeignPageGate};
use super::gate::{GateError, WebhookSpawnPolicyGate};
use super::{http, log, routes_agent, routes_fleet, sockets};
use crate::hub::new_real_clock;
use crate::pycompat::str_repr;
use crate::serverauth::webhook_egress;

const CORS_ORIGINS_ENV_VAR: &str = "UTERM_CORS_ORIGINS";

/// Why a manager could not be built.
#[derive(Debug, thiserror::Error)]
pub enum ManagerError {
    /// A configuration field is out of range.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The spawn-policy webhook is unusable.
    #[error(transparent)]
    Gate(#[from] GateError),
    /// The bind address is routable and no operator token is set.
    #[error(
        "Manager API token is required when binding to a non-loopback host ({}). \
         Set the {token_var} environment variable, bind to 127.0.0.1/localhost/::1, \
         or set {ALLOW_UNAUTH_ENV_VAR}=1 to explicitly run unauthenticated.",
        str_repr(.host)
    )]
    AuthTokenRequired {
        /// The configured bind host.
        host: String,
        /// The variable the token is read from.
        token_var: String,
    },
    /// No origin is allowed.
    #[error(
        "CORS origin allowlist is empty; credentialed CORS requires an explicit list of origins \
         (set {CORS_ORIGINS_ENV_VAR} or cors_origins)"
    )]
    CorsEmpty,
    /// Every origin is allowed.
    #[error(
        "CORS wildcard origin '*' is not allowed when credentials are enabled; \
         list explicit origins instead"
    )]
    CorsWildcard,
}

/// A manager and the service in front of it.
pub struct ManagerApp {
    /// The fleet coordinator.
    pub manager: Arc<AgentManager>,
    /// The REST API, with CORS and authentication applied.
    pub router: Router,
}

/// Builds a manager and its API from a configuration, restoring any saved
/// state. A webhook URL in the configuration replaces the policy gate in
/// `options`.
///
/// # Errors
///
/// [`ManagerError`] when the configuration is invalid or would expose the API
/// unauthenticated or to any origin.
pub fn create_manager_app(
    config: ManagerConfig,
    mut options: ManagerOptions,
) -> Result<ManagerApp, ManagerError> {
    config.validate()?;
    if !config.spawn_policy_webhook_url.is_empty() {
        options.policy_gate = Arc::new(WebhookSpawnPolicyGate::new(
            &config.spawn_policy_webhook_url,
            &config.spawn_policy_webhook_secret,
            config.spawn_policy_webhook_timeout_s,
            webhook_egress(config.egress_proxy()?, &new_real_clock()),
        )?);
    }
    let auth = setup_auth(&config, &options.environment)?;
    let origins = allowed_origins(&config, &options)?;
    let gate = ForeignPageGate::new(&origins, admits_anybody_here(&config, &options.environment));
    let unsupported = config.unsupported();
    if !unsupported.is_empty() {
        log::warn("manager_config_unsupported", json!({"fields": unsupported}));
    }

    let manager = AgentManager::new(config, options);
    let mut router = manager_routes(Arc::clone(&manager));
    if let Some(policy) = auth {
        router = router.layer(from_fn_with_state(Arc::new(policy), require_token));
    }
    router = router
        .layer(from_fn_with_state(Arc::new(origins), http::cors))
        .layer(from_fn(http::limit_body))
        .layer(from_fn(http::limit_time))
        // Before all else, whose page a request comes from.
        .layer(from_fn_with_state(Arc::new(gate), refuse_foreign_pages));
    manager.load_state();
    Ok(ManagerApp { manager, router })
}

/// Every route, with neither CORS nor authentication.
pub(super) fn manager_routes(manager: Arc<AgentManager>) -> Router {
    routes_fleet::routes()
        .merge(routes_agent::routes())
        .merge(sockets::routes())
        .fallback(http::not_found)
        .method_not_allowed_fallback(http::method_not_allowed)
        .with_state(manager)
}

/// The API allows credentials, so an empty or wildcard list, which would open
/// it to any site, is refused.
fn allowed_origins(
    config: &ManagerConfig,
    options: &ManagerOptions,
) -> Result<BTreeSet<String>, ManagerError> {
    let from_env = options.environment.get(CORS_ORIGINS_ENV_VAR);
    let origins: BTreeSet<String> = if from_env.is_empty() {
        config.cors_origins.iter().cloned().collect()
    } else {
        let origins = from_env.split(',').map(str::trim);
        origins
            .filter(|o| !o.is_empty())
            .map(str::to_owned)
            .collect()
    };
    if origins.is_empty() {
        return Err(ManagerError::CorsEmpty);
    }
    if origins.contains("*") {
        return Err(ManagerError::CorsWildcard);
    }
    Ok(origins)
}
