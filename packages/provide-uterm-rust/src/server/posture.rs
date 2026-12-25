// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server's report on its own security settings.

use serde_json::{json, Map, Value};

use crate::pycompat::strip;
use crate::serverconfig::{
    is_loopback_host, Environment, IdentityProvider, IdpFailure, SecurityMode, UtermServerConfig,
};

/// Describes which protections `config` relaxes. `declared_auth_mode` is the
/// mode the operator wrote, which startup rewrites for `dev_token`.
///
/// `secure` holds for a production server without a relaxation, or one that
/// only listens on loopback.
#[must_use]
pub fn security_posture(
    config: &UtermServerConfig,
    declared_auth_mode: &str,
) -> Map<String, Value> {
    let bind_host = strip(&config.server.host).to_lowercase();
    let is_loopback = is_loopback_host(&bind_host);
    let auth_mode = strip(declared_auth_mode).to_lowercase();
    let auth = &config.auth;
    let security = &config.security;
    let webhook_idp = auth.identity_provider == IdentityProvider::Webhook;

    let mut opt_outs: Vec<&str> = Vec::new();
    let mut warnings: Vec<&str> = Vec::new();
    if auth_mode == "dev_token" {
        opt_outs.push("auth.mode=dev_token");
        warnings.push("dev_token auth on a non-loopback bind is refused at startup");
    }
    if security.mode == SecurityMode::Dev {
        opt_outs.push("security.mode=dev");
        warnings.push("security.mode=dev strips HSTS/CSP/X-Frame-Options");
        if security.dev_mode_acknowledged {
            opt_outs.push("security.dev_mode_acknowledged");
        }
    }
    if auth.webhook_idp_on_failure == IdpFailure::Viewer {
        opt_outs.push("auth.webhook_idp_on_failure=viewer");
        warnings.push("anonymous-viewer IDP fallback is enabled (webhook_idp_on_failure=viewer)");
    }
    if webhook_idp && !auth.webhook_idp_require_signed_response {
        opt_outs.push("auth.webhook_idp_require_signed_response=false");
        warnings.push(
            "webhook IdP responses are not signature-verified — a forged response can mint a \
             principal",
        );
    }
    if webhook_idp && !auth.webhook_idp_require_response_nonce {
        warnings.push(
            "webhook IdP response replay is blocked only by a per-instance cache (not shared \
             across nodes) — enable auth.webhook_idp_require_response_nonce for HA / strict \
             request-binding",
        );
    }
    if auth_mode == "header" && auth.header_mode_acknowledged {
        opt_outs.push("auth.header_mode_acknowledged");
        warnings.push("header auth trusts X-Uterm-Role headers from callers");
    }
    if auth.allow_adhoc_browser_observers {
        opt_outs.push("auth.allow_adhoc_browser_observers");
        warnings.push("non-admins may observe unregistered (ad-hoc) workers");
    }
    if !security.block_private_connector_targets {
        opt_outs.push(
            "security.block_private_connector_targets=false (connectors may reach internal hosts)",
        );
    }
    if !config.audit.chain_enabled {
        warnings.push(
            "audit log is not tamper-evident (audit.chain_enabled=false) — enable the WORM \
             chain for compliance",
        );
    }
    opt_outs.sort_unstable();
    let secure =
        config.environment == Environment::Production && (is_loopback || opt_outs.is_empty());

    let report = json!({
        "environment": config.environment.as_str(),
        "bind_host": bind_host,
        "is_loopback": is_loopback,
        "auth_mode": auth_mode,
        "dev_opt_outs": opt_outs,
        "idp_signing_required": auth.webhook_idp_require_signed_response,
        "idp_response_replay_protected": true,
        "audit_chain_enabled": config.audit.chain_enabled,
        "warnings": warnings,
        "secure": secure,
    });
    report.as_object().cloned().unwrap_or_default()
}
