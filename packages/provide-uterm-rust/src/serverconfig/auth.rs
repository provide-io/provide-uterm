// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `[auth]`.

use super::error::ErrorDetail;
use super::field::{at_least, seconds, Secret};
use super::url::require_secure_url;
use crate::pycompat::strip;

literal! {
    /// Who decides what a credential is worth.
    pub enum IdentityProvider {
        /// This server.
        #[default]
        Local = "local",
        /// An external service, asked for every request.
        Webhook = "webhook",
    }
}

literal! {
    /// What a request becomes when the external identity provider fails.
    pub enum IdpFailure {
        /// Refused.
        #[default]
        Deny = "deny",
        /// An anonymous viewer.
        Viewer = "viewer",
    }
}

model! {
    /// How a caller proves who it is.
    ///
    /// The combinations that depend on the bind address (header mode, the
    /// development token) are checked at startup, by `serverauth`.
    pub struct AuthConfig {
        /// `jwt`, `dev_token`, `header`; checked at startup.
        mode: String = "jwt".to_owned(),
        /// Header mode: the header naming the caller.
        principal_header: String = "x-uterm-principal".to_owned(),
        /// Header mode: the header with the caller's roles.
        role_header: String = "x-uterm-role".to_owned(),
        /// Header mode: the header with the caller's tenant.
        tenant_header: String = "x-uterm-tenant".to_owned(),
        /// The cookie naming the caller.
        principal_cookie: String = "uterm_principal".to_owned(),
        /// The cookie with the caller's roles.
        role_cookie: String = "uterm_role".to_owned(),
        /// The cookie with the caller's tenant.
        tenant_cookie: String = "uterm_tenant".to_owned(),
        /// The cookie with the surface the caller uses.
        surface_cookie: String = "uterm_surface".to_owned(),
        /// The cookie with the caller's token.
        token_cookie: String = "uterm_token".to_owned(),
        /// The `iss` a token must carry.
        jwt_issuer: String = "provide-uterm".to_owned(),
        /// The `aud` a token must carry.
        jwt_audience: String = "provide-uterm-server".to_owned(),
        /// Where the signing keys are published.
        jwt_jwks_url: Option<String> = None,
        /// The public key, or the shared secret of an HMAC algorithm.
        jwt_public_key_pem: Option<Secret> = None,
        /// The signature algorithms accepted.
        jwt_algorithms: Vec<String> = vec!["HS256".to_owned()],
        /// The clock difference allowed on a token's times.
        clock_skew_seconds: i64 = 15 => at_least(0, "auth.clock_skew_seconds must be >= 0"),
        /// The claim with the roles.
        jwt_roles_claim: String = "roles".to_owned(),
        /// The claim with the scopes.
        jwt_scopes_claim: String = "scope".to_owned(),
        /// The claim with the tenant.
        jwt_tenant_claim: String = "tenant_id".to_owned(),
        /// The token workers present.
        worker_bearer_token: Option<Secret> = None,
        /// Whether API keys are accepted.
        api_keys_enabled: bool = false,
        /// The operator has read what header mode trusts.
        header_mode_acknowledged: bool = false,
        /// Refuse to start on any other mode.
        require_jwt_in_production: bool = false,
        /// Header mode: the proxies whose identity headers are believed.
        trusted_proxy_ips: Vec<String> = Vec::new(),
        /// The secret upstream proxies sign identity frames with.
        upstream_proxy_secret: Option<Secret> = None,
        /// Refuse unsigned identity frames.
        require_upstream_proxy_secret: bool = false,
        /// The role of a verified token that names no known one.
        jwt_default_role: Option<String> = None,
        /// Fills an empty key URL and issuer for Cloudflare Access.
        cf_access_team_domain: Option<String> = None,
        /// Who decides what a credential is worth.
        identity_provider: IdentityProvider = IdentityProvider::Local,
        /// Take roles from the external provider's answer.
        delegate_roles: bool = true,
        /// The external provider.
        webhook_idp_url: Option<String> = None,
        /// The secret that signs both directions of the exchange.
        webhook_idp_secret: Option<Secret> = None,
        /// How long the external provider may take.
        webhook_idp_timeout_s: f64 = 2.0 => seconds("auth.webhook_idp_timeout_s"),
        /// What its failure makes of the request.
        webhook_idp_on_failure: IdpFailure = IdpFailure::Deny,
        /// Refuse an unsigned answer.
        webhook_idp_require_signed_response: bool = true,
        /// Refuse an answer that does not repeat the request's nonce.
        webhook_idp_require_response_nonce: bool = false,
        /// Request headers forwarded on top of the credentials.
        webhook_idp_forward_headers: Vec<String> = Vec::new(),
        /// Request cookies forwarded on top of the credentials.
        webhook_idp_forward_cookies: Vec<String> = Vec::new(),
        /// Let a viewer watch a worker that has no session definition.
        allow_adhoc_browser_observers: bool = false,
    }
    rules rules;
}

/// Whether an optional secret is missing or only spaces.
pub(super) fn is_blank(value: Option<&Secret>) -> bool {
    value.is_none_or(|value| strip(value.expose()).is_empty())
}

fn rules(auth: &mut AuthConfig) -> Result<(), ErrorDetail> {
    if auth.require_upstream_proxy_secret && is_blank(auth.upstream_proxy_secret.as_ref()) {
        return Err(ErrorDetail::value(
            "auth.upstream_proxy_secret is required when auth.require_upstream_proxy_secret=True",
        ));
    }
    fill_cloudflare_access(auth);
    require_secure_url(auth.webhook_idp_url.as_deref(), "auth.webhook_idp_url")?;
    require_secure_url(auth.jwt_jwks_url.as_deref(), "auth.jwt_jwks_url")?;
    // The answer's signature cannot be checked without the secret.
    if auth.identity_provider == IdentityProvider::Webhook
        && auth.webhook_idp_require_signed_response
        && is_blank(auth.webhook_idp_secret.as_ref())
    {
        return Err(ErrorDetail::value(
            "requiring a signed IdP response needs auth.webhook_idp_secret; set the secret or \
             set auth.webhook_idp_require_signed_response=false to disable verification",
        ));
    }
    Ok(())
}

/// Fills an empty key URL and issuer from the team domain. What the operator
/// wrote wins.
fn fill_cloudflare_access(auth: &mut AuthConfig) {
    let team = strip(auth.cf_access_team_domain.as_deref().unwrap_or_default());
    let team = team.strip_prefix("https://").unwrap_or(team);
    let team = team.strip_prefix("http://").unwrap_or(team);
    let team = team.split('/').next().unwrap_or_default();
    let team = strip(team.strip_suffix(".cloudflareaccess.com").unwrap_or(team));
    if team.is_empty() {
        return;
    }
    let issuer = format!("https://{team}.cloudflareaccess.com");
    if strip(auth.jwt_jwks_url.as_deref().unwrap_or_default()).is_empty() {
        auth.jwt_jwks_url = Some(format!("{issuer}/cdn-cgi/access/certs"));
    }
    if strip(&auth.jwt_issuer).is_empty() {
        auth.jwt_issuer = issuer;
    }
}
