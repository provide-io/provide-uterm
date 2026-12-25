// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The checks made once, before the server listens.

use std::str::FromStr as _;

use super::devidp::{setup_dev_idp, DevIdpError, DevIdpOptions};
use super::jwt::JwtVerifier;
use super::keytext::is_public_key_text;
use super::request::parse_peer_ip;
use super::warn;
use crate::pycompat::{str_repr, strip};
use crate::serverconfig::{
    is_blank, is_loopback_host, AuthConfig, Environment, IdentityProvider, IdpFailure, Secret,
    SecurityMode, UtermServerConfig,
};

/// The shortest token or shared secret a reachable server may use, in
/// characters. That is 128 bits even in hex.
pub const MIN_SECRET_CHARS: usize = 32;

const AUTH_MODES: [&str; 5] = ["dev_token", "jwt", "header", "api_key", "webhook"];

const PLACEHOLDERS: [&str; 10] = [
    "key",
    "token",
    "secret",
    "secret123",
    "dummy-token",
    "dummy-secret",
    "worker-token",
    "worker-secret",
    "jwt-secret",
    "jwt-secret-key",
];

const PLACEHOLDER_MARKERS: [&str; 6] = [
    "change-me",
    "changeme",
    "placeholder",
    "replace-me",
    "replace_with",
    "replace-with",
];

const HMAC_ALGORITHMS: [&str; 3] = ["HS256", "HS384", "HS512"];

const PEM_PREFIX: &str = "-----BEGIN";

/// Why the server must not start.
#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    /// A setting is missing, unsafe, or at odds with another.
    #[error("{message}")]
    Setting {
        /// The dotted name of the setting to change.
        field: &'static str,
        /// What is wrong. Never quotes a secret.
        message: String,
    },
    /// The development token could not be issued.
    #[error(transparent)]
    DevIdp(#[from] DevIdpError),
}

impl StartupError {
    /// The dotted name of the setting to change, if it is about one.
    #[must_use]
    pub fn field(&self) -> Option<&'static str> {
        match self {
            Self::Setting { field, .. } => Some(field),
            Self::DevIdp(_) => None,
        }
    }
}

fn refuse(field: &'static str, message: impl Into<String>) -> Result<(), StartupError> {
    Err(StartupError::Setting {
        field,
        message: message.into(),
    })
}

/// All of the startup checks. A `dev_token` configuration becomes a `jwt` one
/// on the way.
///
/// # Errors
///
/// The first setting the server must not start with.
pub fn validate_startup(
    config: &mut UtermServerConfig,
    dev_idp: &DevIdpOptions,
) -> Result<(), StartupError> {
    validate_auth_config(config, dev_idp)?;
    validate_security_config(config)?;
    validate_environment_profile(config)
}

/// Checks the authentication mode and its keys, issuing the development token
/// in `dev_token` mode.
///
/// # Errors
///
/// The first setting that is missing, unsafe, or at odds with another.
pub fn validate_auth_config(
    config: &mut UtermServerConfig,
    dev_idp: &DevIdpOptions,
) -> Result<(), StartupError> {
    let host = strip(&config.server.host).to_lowercase();
    let mut mode = strip(&config.auth.mode).to_lowercase();
    if mode == "dev_token" {
        if !is_loopback_host(&host) {
            return refuse(
                "server.host",
                format!(
                    "auth.mode='dev_token' is only permitted when server.host is a loopback \
                     address (127.0.0.1, localhost, or ::1). Got: {host}"
                ),
            );
        }
        setup_dev_idp(&mut config.auth, dev_idp)?;
        "jwt".clone_into(&mut mode);
    }
    match mode.as_str() {
        "header" => validate_header_mode(config, &host)?,
        "dev" | "none" => {
            return refuse(
                "auth.mode",
                "AUTH_MODE=dev and 'none' have been removed for security reasons. Use \
                 'dev_token' for local development or 'jwt' for production.",
            );
        }
        known if AUTH_MODES.contains(&known) => {}
        unknown => {
            let allowed = AUTH_MODES.map(str_repr).join(", ");
            let unknown = str_repr(unknown);
            return refuse(
                "auth.mode",
                format!("auth.mode must be one of {allowed}; got: {unknown}"),
            );
        }
    }
    if is_blank(config.auth.worker_bearer_token.as_ref()) {
        return refuse(
            "auth.worker_bearer_token",
            format!("auth.worker_bearer_token is required when auth.mode='{mode}'"),
        );
    }
    if config.auth.require_jwt_in_production || !is_loopback_host(&host) {
        validate_secrets(config, &mode)?;
    }
    if mode == "jwt" {
        validate_jwt(&config.auth)?;
    }
    let webhook = config.auth.webhook_idp_url.as_deref().unwrap_or_default();
    if config.auth.identity_provider == IdentityProvider::Webhook && strip(webhook).is_empty() {
        return refuse(
            "auth.webhook_idp_url",
            "auth.webhook_idp_url is required when auth.identity_provider='webhook'",
        );
    }
    // As in the reference the server starts all the same: API keys go on working.
    if let Some(reason) = why_no_token_works(&mode, &config.auth) {
        warn(&format!("every token will be refused: {reason}"));
    }
    Ok(())
}

fn text(secret: Option<&Secret>) -> &str {
    secret.map_or("", Secret::expose)
}

fn validate_header_mode(config: &UtermServerConfig, host: &str) -> Result<(), StartupError> {
    if !config.auth.header_mode_acknowledged {
        return refuse(
            "auth.header_mode_acknowledged",
            "auth.mode='header' requires auth.header_mode_acknowledged=true. This mode trusts \
             X-Principal/X-Role from all callers — only safe behind a reverse proxy.",
        );
    }
    let trusted = &config.auth.trusted_proxy_ips;
    if trusted.is_empty() && !is_loopback_host(host) {
        return refuse(
            "auth.trusted_proxy_ips",
            format!(
                "auth.mode='header' on a non-loopback bind ({}) requires auth.trusted_proxy_ips \
                 to be set to the source IP(s) of the trusted reverse proxy/load balancer.  \
                 Without an IP allowlist, any caller that can reach the listener can claim any \
                 role via X-Uterm-Role.",
                str_repr(host)
            ),
        );
    }
    if let Some(bad) = trusted.iter().find(|ip| parse_peer_ip(ip).is_none()) {
        return refuse(
            "auth.trusted_proxy_ips",
            format!(
                "auth.trusted_proxy_ips: {} is not an IP address",
                str_repr(bad)
            ),
        );
    }
    let from = if trusted.is_empty() {
        "loopback callers".to_owned()
    } else {
        format!("trusted proxy IPs {}", trusted.join(", "))
    };
    warn(&format!(
        "auth_mode=header: trusting X-Principal/X-Role headers from {from}. This mode MUST run \
         behind a reverse proxy that sets these headers. Direct exposure allows any client to \
         claim any identity."
    ));
    Ok(())
}

fn is_placeholder(value: &str) -> bool {
    let value = strip(value).to_lowercase();
    PLACEHOLDERS.contains(&value.as_str())
        || PLACEHOLDER_MARKERS
            .iter()
            .any(|marker| value.contains(marker))
}

fn is_short(value: &str) -> bool {
    (1..MIN_SECRET_CHARS).contains(&value.chars().count())
}

/// Refuses example and guessable secrets on a server others can reach.
fn validate_secrets(config: &UtermServerConfig, mode: &str) -> Result<(), StartupError> {
    let auth = &config.auth;
    let worker = text(auth.worker_bearer_token.as_ref());
    if is_placeholder(worker) {
        return refuse(
            "auth.worker_bearer_token",
            format!(
                "auth.worker_bearer_token uses a known placeholder value when \
                 auth.mode='{mode}'. Set a high-entropy runtime token."
            ),
        );
    }
    if is_short(worker) {
        return refuse(
            "auth.worker_bearer_token",
            format!(
                "auth.worker_bearer_token is shorter than {MIN_SECRET_CHARS} characters when \
                 auth.mode='{mode}' on a non-loopback host. Use at least 32 chars of \
                 high-entropy material (e.g. `python -c 'import secrets; \
                 print(secrets.token_urlsafe(32))'`)."
            ),
        );
    }
    let key = strip(text(auth.jwt_public_key_pem.as_ref()));
    if mode == "jwt" && is_placeholder(key) {
        return refuse(
            "auth.jwt_public_key_pem",
            "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. Set a \
             real JWT public key or HS256 shared secret.",
        );
    }
    let mut algorithms = auth.jwt_algorithms.iter();
    let hmac = algorithms.any(|a| strip(a).to_uppercase().starts_with("HS"));
    if mode == "jwt" && hmac && !key.starts_with(PEM_PREFIX) && is_short(key) {
        return refuse(
            "auth.jwt_public_key_pem",
            format!(
                "auth.jwt_public_key_pem is an HMAC shared secret shorter than \
                 {MIN_SECRET_CHARS} characters. RFC 8725 §3.5 requires HS256 keys ≥256 bits — \
                 use a longer secret or switch to an asymmetric algorithm (RS256/ES256)."
            ),
        );
    }
    let webhook = text(auth.webhook_idp_secret.as_ref());
    if auth.identity_provider == IdentityProvider::Webhook {
        if is_placeholder(webhook) {
            return refuse(
                "auth.webhook_idp_secret",
                "auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy \
                 runtime secret.",
            );
        }
        if is_short(webhook) {
            return refuse(
                "auth.webhook_idp_secret",
                format!(
                    "auth.webhook_idp_secret is shorter than {MIN_SECRET_CHARS} characters when \
                     auth.identity_provider='webhook' on a non-loopback host. Use at least 32 \
                     chars of high-entropy material (e.g. `python -c 'import secrets; \
                     print(secrets.token_urlsafe(32))'`)."
                ),
            );
        }
    }
    Ok(())
}

fn validate_jwt(auth: &AuthConfig) -> Result<(), StartupError> {
    const ALGORITHMS: &str = "auth.jwt_algorithms";
    if auth.jwt_algorithms.is_empty() {
        return refuse(
            ALGORITHMS,
            "auth.jwt_algorithms must not be empty when auth.mode='jwt'",
        );
    }
    let mut names = auth.jwt_algorithms.iter();
    if names.any(|name| strip(name).eq_ignore_ascii_case("none")) {
        return refuse(ALGORITHMS, "'none' is not permitted in auth.jwt_algorithms");
    }
    let key = text(auth.jwt_public_key_pem.as_ref());
    let has_jwks = has_jwks(auth);
    if is_blank(auth.jwt_public_key_pem.as_ref()) && !has_jwks {
        return refuse(
            "auth.jwt_public_key_pem",
            "configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'",
        );
    }
    // Accepting a shared secret and a public key at once lets anyone sign with
    // the public key as if it were the secret.
    let hmac = auth.jwt_algorithms.iter().any(|name| is_hmac(name));
    let asymmetric = !auth.jwt_algorithms.iter().all(|name| is_hmac(name));
    if hmac && (asymmetric || is_public_key_text(key) || has_jwks) {
        return refuse(
            ALGORITHMS,
            "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric \
             algorithms or an asymmetric verification key (PEM public key / JWKS URL). \
             Accepting both enables JWT algorithm-confusion forgery — use only HMAC or only \
             asymmetric algorithms.",
        );
    }
    Ok(())
}

fn is_hmac(name: &str) -> bool {
    HMAC_ALGORITHMS.contains(&strip(name).to_uppercase().as_str())
}

fn has_jwks(auth: &AuthConfig) -> bool {
    auth.jwt_jwks_url
        .as_ref()
        .is_some_and(|url| !url.is_empty())
}

/// What will have tokens refused, whoever signed them. In `header` mode that is
/// as it should be.
pub(super) fn why_no_token_works(mode: &str, auth: &AuthConfig) -> Option<String> {
    if mode == "header" {
        return None;
    }
    if mode != "jwt" {
        let mode = str_repr(mode);
        return Some(format!("auth.mode={mode} takes API keys only"));
    }
    let mut names = auth.jwt_algorithms.iter();
    if !names.any(|name| jsonwebtoken::Algorithm::from_str(name).is_ok()) {
        return Some("auth.jwt_algorithms names no supported algorithm".to_owned());
    }
    if has_jwks(auth) {
        return None;
    }
    let hmac = auth.jwt_algorithms.iter().any(|name| is_hmac(name));
    match JwtVerifier::from_key_text(text(auth.jwt_public_key_pem.as_ref())) {
        Ok(key) if key.is_shared_secret() == hmac => None,
        Ok(_) => Some(
            "auth.jwt_public_key_pem is no public key for the algorithms in auth.jwt_algorithms"
                .to_owned(),
        ),
        Err(error) => Some(format!("auth.jwt_public_key_pem: {error}")),
    }
}

/// Refuses the relaxed `dev` security headers on a server others can reach.
///
/// # Errors
///
/// As described, without `security.dev_mode_acknowledged`.
pub fn validate_security_config(config: &UtermServerConfig) -> Result<(), StartupError> {
    if config.security.mode != SecurityMode::Dev
        || config.security.dev_mode_acknowledged
        || is_loopback_host(&config.server.host)
    {
        return Ok(());
    }
    let host = str_repr(&strip(&config.server.host).to_lowercase());
    refuse(
        "security.mode",
        format!(
            "security.mode='dev' on a non-loopback bind ({host}) strips HSTS/CSP/\
             X-Frame-Options, disabling clickjacking/transport/content-injection protection. Use \
             security.mode='strict', or set security.dev_mode_acknowledged=true to intentionally \
             serve the relaxed header set on a routable host."
        ),
    )
}

/// Refuses, for a production server others can reach, a webhook identity
/// provider that fails open or whose answers are not signed.
///
/// # Errors
///
/// As described.
pub fn validate_environment_profile(config: &UtermServerConfig) -> Result<(), StartupError> {
    if config.environment != Environment::Production || is_loopback_host(&config.server.host) {
        return Ok(());
    }
    let auth = &config.auth;
    if auth.webhook_idp_on_failure == IdpFailure::Viewer {
        return refuse(
            "auth.webhook_idp_on_failure",
            "environment='production' on a non-loopback bind refuses \
             auth.webhook_idp_on_failure='viewer': this fails open to an anonymous viewer \
             principal whenever the webhook IdP errors (timeout, HTTP error, network down). Use \
             auth.webhook_idp_on_failure='deny', or set environment='dev' to intentionally \
             accept the fail-open behaviour.",
        );
    }
    if auth.identity_provider == IdentityProvider::Webhook
        && !auth.webhook_idp_require_signed_response
    {
        return refuse(
            "auth.webhook_idp_require_signed_response",
            "environment='production' on a non-loopback bind refuses \
             auth.identity_provider='webhook' with \
             auth.webhook_idp_require_signed_response=false: an unsigned IdP response can be \
             forged in transit to mint any principal. Set \
             auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set \
             environment='dev' to intentionally accept the unverified-response behaviour.",
        );
    }
    Ok(())
}
