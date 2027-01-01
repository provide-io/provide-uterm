// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Authentication and authorization of the hosted server.
//!
//! An [`IdentityProvider`] turns the credentials of a request
//! ([`AuthRequest`]) into a [`Principal`]: [`LocalIdentityProvider`] reads API
//! keys, JWTs or the headers of a trusted proxy, and
//! [`WebhookIdentityProvider`] asks an external service. An
//! [`AuthorizationService`] then says what the principal may do, by local
//! role rules or by asking a webhook, and holds the share-viewer
//! revocations. [`validate_startup`] is run once, before the server listens,
//! and refuses configurations that would authenticate nobody or everybody.
//!
//! Everything that arrives from outside is untrusted: roles are reduced to
//! the three known ones, tokens are checked against an algorithm allow-list
//! that the key's own kind must match, webhook answers are bounded, signed
//! and bound to their request. Failures give less, never more: an anonymous
//! viewer, no capability, or an error.

use serde_json::{Map, Value};

mod apikeys;
mod authorization;
mod devidp;
mod egress;
mod factory;
pub mod gateway_pass;
mod jwks;
mod jwt;
mod keytext;
mod local;
mod outbound;
mod principal;
mod request;
mod revocation;
mod roles;
mod route;
mod security_headers;
mod signing;
pub mod ssh_key_text;
pub(crate) use local::API_KEY_HEADER;
mod trace;
mod validate;
mod webhook_authz;
mod webhook_behavior;
mod webhook_idp;
mod webhook_policy;
mod webhook_telemetry;

#[cfg(test)]
pub(crate) mod tests;

pub use crate::people::canonical_tenant_id;
pub use apikeys::{ApiKey, ApiKeyError, ApiKeyStore, INVALID_TENANT_MESSAGE};
pub use authorization::{
    AuthorizationProvider, AuthorizationService, Capability, LocalAuthorizationProvider,
};
#[cfg(test)]
pub(crate) use devidp::sign_hs256;
pub use devidp::{
    dev_token_path, read_dev_token, setup_dev_idp, DevIdpError, DevIdpOptions, DEV_TOKEN_PATH_ENV,
    DEV_TOKEN_TTL_S,
};
pub(crate) use egress::{
    addresses_in_host, connector_addresses, is_metadata_address, names_a_host,
};
pub use egress::{
    assert_connector_target_allowed, assert_ip_allowed, assert_session_egress_allowed,
    CachingResolver, EgressError, Resolver, SystemResolver, EGRESS_DNS_TTL_S,
    EGRESS_RESOLVE_TIMEOUT_S,
};
pub use factory::{authorization_service_from_config, identity_provider_from_config};
pub(crate) use factory::{
    behavioral_gate_from_config, operator_egress, output_gate_from_config, policy_gate_from_config,
    telemetry_sink_from_config, webhook_egress,
};
pub use jwt::{JwtError, JwtOptions, JwtVerifier, MAX_TOKEN_BYTES};
pub use local::LocalIdentityProvider;
pub use outbound::WebhookError;
pub(crate) use outbound::{bearer_headers, client_along, post_along, HttpClient};
pub use principal::{
    anonymous, AuditEvent, AuditHook, AuthError, IdentityProvider, Principal, ANONYMOUS,
};
pub(crate) use request::name_in_cookie;
pub use request::{extract_bearer_token, parse_peer_ip, AuthRequest};
pub use revocation::{
    is_share_subject_of, is_share_viewer, Revoked, ShareViewerRevocationError,
    SHARE_VIEWER_REVOCATIONS_MAX, SHARE_VIEWER_REVOCATIONS_PER_PRINCIPAL_MAX,
    SHARE_VIEWER_REVOCATION_TTL_S, SHARE_VIEWER_REVOKE_BODY_MAX_BYTES,
    SHARE_VIEWER_SUBJECT_MAX_BYTES, SHARE_VIEWER_SUBJECT_REVOCATIONS_MAX,
    SHARE_VIEWER_SUBJECT_REVOCATIONS_PER_SESSION_MAX,
};
pub use roles::{filter_known_roles, Role};
#[cfg(all(test, any(not(mutation_slice), mutation_server)))]
pub(crate) use route::Way;
pub use route::{assert_webhook_target_allowed, Egress};
pub(crate) use route::{NoRoute, Route};
pub use security_headers::resolve_security_headers;
pub use signing::{build_webhook_signature, verify_webhook_signature, WEBHOOK_SIGNATURE_MAX_AGE_S};
pub(crate) use trace::Trace;
pub use validate::{
    validate_auth_config, validate_environment_profile, validate_security_config, validate_startup,
    StartupError, MIN_SECRET_CHARS,
};
pub(crate) use webhook_authz::heard;
#[cfg(test)]
pub(crate) use webhook_authz::unanswered;
pub use webhook_authz::{WebhookAuthorizationProvider, WebhookAuthzOptions};
pub use webhook_behavior::WebhookBehavioralAuditGate;
pub use webhook_idp::{WebhookIdentityProvider, WebhookIdpOptions};
pub use webhook_policy::WebhookPolicyGate;
pub use webhook_telemetry::WebhookTelemetrySink;

/// The module's logger name.
const LOGGER: &str = "uterm.serverauth";

fn warn(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).warn(message);
}

fn debug(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).debug(message);
}

fn info(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).info(message);
}

/// The object `value` is, if it is one.
fn object(value: Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// `secrets.token_urlsafe(n)`: `n` random bytes as unpadded URL-safe base64.
fn random_token(bytes: usize) -> Result<String, getrandom::Error> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;

    let mut raw = zeroize::Zeroizing::new(vec![0_u8; bytes]);
    getrandom::getrandom(&mut raw)?;
    Ok(URL_SAFE_NO_PAD.encode(raw.as_slice()))
}
