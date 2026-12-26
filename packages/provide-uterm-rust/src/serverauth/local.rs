// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Authentication by API key, JWT or the headers of a trusted proxy.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::apikeys::ApiKeyStore;
use super::jwks::JwksClient;
use super::jwt::{whole, JwtError, JwtOptions, JwtVerifier, UnverifiedToken};
use super::principal::{
    anonymous, AuditEvent, AuditHook, AuthError, IdentityProvider, Principal, ANONYMOUS,
};
use super::request::{extract_bearer_token, name_from_cookie, parse_peer_ip, AuthRequest};
use super::roles::{filter_known_roles, Role};
use super::route::Egress;
use super::{object, warn};
use crate::hub::SharedClock;
use crate::people::canonical_tenant_id;
use crate::pycompat::{str_repr, str_value, strip, words};
use crate::serverconfig::AuthConfig;

/// The header that carries an API key.
pub(crate) const API_KEY_HEADER: &str = "x-api-key";

/// Where Cloudflare Access puts its JWT. It is checked like any other token;
/// the plain-text headers it also sends are not looked at.
const CF_ACCESS_HEADER: &str = "cf-access-jwt-assertion";
const CF_ACCESS_COOKIE: &str = "CF_Authorization";

/// The claim that confines an `admin` role to one session.
const ADMIN_SESSION_SCOPE_CLAIM: &str = "admin_session_scope";

/// 2^53, in Unix seconds: a token may name an end that is never reached.
const NO_END_IN_SIGHT: f64 = 9_007_199_254_740_992.0;

/// The longest session id that claim can hold.
const MAX_SESSION_SCOPE_BYTES: usize = 128;

enum Keys {
    /// None is configured.
    Missing,
    /// The configured key, or why it cannot be used.
    Fixed(Result<JwtVerifier, JwtError>),
    /// Those the issuer publishes.
    Published(Box<JwksClient>),
}

/// The built-in [`IdentityProvider`].
pub struct LocalIdentityProvider {
    auth: AuthConfig,
    mode: String,
    options: JwtOptions,
    keys: Keys,
    trusted: Vec<IpAddr>,
    api_keys: Option<Arc<ApiKeyStore>>,
    clock: SharedClock,
    audit: Option<AuditHook>,
}

impl fmt::Debug for LocalIdentityProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalIdentityProvider")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl LocalIdentityProvider {
    /// A provider for settings that [`validate_startup`](super::validate_startup)
    /// has accepted. API keys work only when enabled and with a store. `egress`
    /// is the way to the issuer's keys.
    #[must_use]
    pub fn new(
        auth: AuthConfig,
        api_keys: Option<Arc<ApiKeyStore>>,
        egress: Egress,
        clock: SharedClock,
        audit: Option<AuditHook>,
    ) -> Self {
        let present = |url: &&String| !url.is_empty();
        let keys = match (&auth.jwt_jwks_url, &auth.jwt_public_key_pem) {
            (Some(url), _) if present(&url) => Keys::Published(Box::new(JwksClient::new(
                url.clone(),
                egress,
                clock.clone(),
            ))),
            (_, Some(key)) if !strip(key.expose()).is_empty() => {
                Keys::Fixed(JwtVerifier::from_key_text(key.expose()))
            }
            _ => Keys::Missing,
        };
        // Anything past a minute or two is a mistake; the cast is exact there.
        #[allow(clippy::cast_precision_loss)]
        let leeway = auth.clock_skew_seconds.max(0) as f64;
        let options = JwtOptions {
            algorithms: auth.jwt_algorithms.clone(),
            issuer: Some(auth.jwt_issuer.clone()),
            audience: Some(auth.jwt_audience.clone()),
            leeway,
            require: vec!["sub".to_owned(), "exp".to_owned()],
        };
        // An entry that is not an address matches nobody.
        let trusted = auth.trusted_proxy_ips.iter();
        let trusted = trusted.filter_map(|ip| parse_peer_ip(ip)).collect();
        Self {
            mode: strip(&auth.mode).to_lowercase(),
            auth,
            options,
            keys,
            trusted,
            api_keys,
            clock,
            audit,
        }
    }

    fn record(&self, action: &'static str, by: Option<(&str, Option<&str>)>, detail: Value) {
        if let Some(audit) = &self.audit {
            audit(AuditEvent {
                action,
                principal: by.map(|(principal, _)| principal.to_owned()),
                tenant_id: by.and_then(|(_, tenant)| tenant).map(str::to_owned),
                detail: object(detail).unwrap_or_default(),
            });
        }
    }

    /// Checks a JWT and reads the principal from its claims.
    ///
    /// # Errors
    ///
    /// The token is refused, or its claims make no principal.
    pub async fn principal_from_jwt(&self, token: &str) -> Result<Principal, JwtError> {
        let now = self.clock.wall();
        let claims = match &self.keys {
            Keys::Missing => return Err(JwtError::NoKey),
            Keys::Fixed(Err(error)) => return Err(error.clone()),
            Keys::Fixed(Ok(key)) => key.decode(token, &self.options, now)?,
            Keys::Published(keys) => {
                let key = keys.key(UnverifiedToken::parse(token)?.kid()).await?;
                key.decode(token, &self.options, now)?
            }
        };
        self.principal_from_claims(claims)
    }

    fn principal_from_claims(&self, claims: Map<String, Value>) -> Result<Principal, JwtError> {
        let text = |name: &str| match claim(&claims, name) {
            None | Some(Value::Null) => String::new(),
            Some(value) => strip(&str_value(value)).to_owned(),
        };
        let subject_id = text("sub");
        if subject_id.is_empty() {
            return Err(JwtError::Claim("sub claim is required"));
        }
        let tenant = text(&self.auth.jwt_tenant_claim);
        let tenant_id = canonical_tenant_id(&tenant).map(str::to_owned);
        if tenant_id.is_none() && !tenant.is_empty() {
            return Err(JwtError::Claim("invalid tenant_id claim"));
        }
        let admin_session_scope = admin_session_scope(claims.get(ADMIN_SESSION_SCOPE_CLAIM))?;
        let expires_at = claims.get("exp").and_then(whole);
        // To the second when the token is taken no more.
        let signed_in_until = expires_at.map(|at| (at + self.options.leeway).min(NO_END_IN_SIGHT));
        Ok(Principal {
            subject_id,
            tenant_id,
            roles: self.roles_from_claims(&claims),
            scopes: self.scopes_from_claims(&claims),
            claims,
            display_name: None,
            admin_session_scope,
            tunnel_share: false,
            link: None,
            gateway: None,
            signed_in_until,
        })
    }

    /// The known roles in the roles claim, else the configured default role,
    /// else `viewer`.
    pub(super) fn roles_from_claims(&self, claims: &Map<String, Value>) -> BTreeSet<Role> {
        let known: BTreeSet<Role> = match claim(claims, &self.auth.jwt_roles_claim) {
            Some(Value::String(names)) => names
                .split(',')
                .flat_map(words)
                .filter_map(Role::parse)
                .collect(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| Role::parse(&str_value(item)))
                .collect(),
            _ => BTreeSet::new(),
        };
        if known.is_empty() {
            filter_known_roles(&self.auth.jwt_default_role)
        } else {
            known
        }
    }

    /// The scopes claim: words of a string, or items of a list.
    pub(super) fn scopes_from_claims(&self, claims: &Map<String, Value>) -> BTreeSet<String> {
        match claim(claims, &self.auth.jwt_scopes_claim) {
            Some(Value::String(names)) => words(names).map(str::to_owned).collect(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| strip(&str_value(item)).to_owned())
                .filter(|scope| !scope.is_empty())
                .collect(),
            _ => BTreeSet::new(),
        }
    }

    /// Whether the peer may say who the request is from. Without a list of
    /// proxies the server is bound to loopback, so nobody else can.
    fn is_trusted_peer(&self, peer: Option<IpAddr>) -> bool {
        peer.is_some_and(|peer| {
            if self.auth.trusted_proxy_ips.is_empty() {
                peer.is_loopback()
            } else {
                self.trusted.contains(&peer)
            }
        })
    }

    /// The principal the headers name, or the cookies when no identity header
    /// is there, not even an empty one. The two are not mixed: a proxy that
    /// sends a user without a role must not leave the role to a cookie the
    /// browser made up.
    pub(super) fn principal_from_headers(&self, request: &AuthRequest) -> Principal {
        let auth = &self.auth;
        let names = [
            &auth.principal_header,
            &auth.role_header,
            &auth.tenant_header,
        ];
        if names.iter().any(|name| request.is_ambiguous(name)) {
            warn("header_auth_rejected_repeated_header");
            return anonymous();
        }
        let headers = names.map(|name| request.header(name).map(strip));
        let [principal, role, tenant] = if headers.iter().any(Option::is_some) {
            headers.map(|value| value.filter(|value| !value.is_empty()).map(Cow::from))
        } else {
            [
                request.cookie(&auth.principal_cookie).map(name_from_cookie),
                request.cookie(&auth.role_cookie).map(Cow::from),
                request.cookie(&auth.tenant_cookie).map(Cow::from),
            ]
        };
        let tenant = tenant.as_deref();
        let tenant_id = tenant.and_then(canonical_tenant_id);
        if tenant.is_some() && tenant_id.is_none() {
            return anonymous();
        }
        Principal {
            tenant_id: tenant_id.map(str::to_owned),
            ..Principal::new(
                principal.as_deref().unwrap_or(ANONYMOUS),
                filter_known_roles(role.as_deref()),
            )
        }
    }

    /// The principal of an API key, or `None` for the other ways to try.
    fn principal_from_api_key(&self, request: &AuthRequest) -> Option<Principal> {
        let store = self
            .api_keys
            .as_ref()
            .filter(|_| self.auth.api_keys_enabled)?;
        let raw_key = strip(request.header(API_KEY_HEADER)?);
        if raw_key.is_empty() {
            return None;
        }
        let Some(key) = store.validate(raw_key) else {
            warn("api_key_auth_failed key_id=unknown");
            self.record("auth.failure", None, json!({"method": "api_key"}));
            return None;
        };
        let refuse = |reason: &str| {
            warn(&format!(
                "api_key_auth_failed key_id={} reason={reason}",
                key.key_id
            ));
            let detail = json!({"method": "api_key", "key_id": key.key_id, "reason": reason});
            self.record("auth.failure", None, detail);
        };
        let Some(tenant) = canonical_tenant_id(&key.tenant_id) else {
            refuse("missing_or_invalid_tenant");
            return None;
        };
        // The names are exact: a key must not become an admin by a typo.
        let named = |role: &Role| key.scopes.contains(role.as_str());
        let Some(role) = Role::ALL.into_iter().rev().find(named) else {
            refuse("unrecognized_or_empty_scope");
            return None;
        };
        self.record(
            "auth.success",
            Some((&key.key_id, Some(tenant))),
            json!({"method": "api_key"}),
        );
        let mut principal = Principal::new(format!("apikey:{}", key.key_id), [role]);
        principal.tenant_id = Some(tenant.to_owned());
        principal.scopes = BTreeSet::from(["*".to_owned()]);
        principal.claims = Map::from_iter([
            ("key_id".to_owned(), json!(key.key_id)),
            ("key_name".to_owned(), json!(key.name)),
        ]);
        Some(principal)
    }

    fn token<'a>(&self, request: &'a AuthRequest) -> Option<&'a str> {
        extract_bearer_token(request)
            .or_else(|| {
                let token = strip(request.header(CF_ACCESS_HEADER)?);
                (!token.is_empty()).then_some(token)
            })
            .or_else(|| request.cookie(CF_ACCESS_COOKIE))
            .or_else(|| request.cookie(&self.auth.token_cookie))
    }

    /// The principal of a request. One whose credentials are refused is
    /// anonymous.
    ///
    /// # Errors
    ///
    /// The configured mode does not exist.
    pub async fn resolve(&self, request: &AuthRequest) -> Result<Principal, AuthError> {
        if let Some(principal) = self.principal_from_api_key(request) {
            return Ok(principal);
        }
        match self.mode.as_str() {
            "header" => Ok(self.resolve_header(request)),
            "jwt" => Ok(self.resolve_jwt(request).await),
            // An API key would have been found above.
            "api_key" | "webhook" => Ok(anonymous()),
            _ => Err(AuthError::UnknownMode(str_repr(&self.mode))),
        }
    }

    fn resolve_header(&self, request: &AuthRequest) -> Principal {
        let peer = request.source_ip();
        if self.is_trusted_peer(peer) {
            return self.principal_from_headers(request);
        }
        let peer = peer.map(|ip| ip.to_string()).unwrap_or_default();
        warn(&format!(
            "header_auth_rejected_untrusted_source source={peer}"
        ));
        self.record(
            "auth.failure",
            None,
            json!({"method": "header", "reason": "untrusted_source", "source_ip": peer}),
        );
        anonymous()
    }

    async fn resolve_jwt(&self, request: &AuthRequest) -> Principal {
        let Some(token) = self.token(request) else {
            return anonymous();
        };
        match self.principal_from_jwt(token).await {
            Ok(principal) => {
                let by = (
                    principal.subject_id.as_str(),
                    principal.tenant_id.as_deref(),
                );
                self.record("auth.success", Some(by), json!({}));
                principal
            }
            Err(error) => {
                let error = error.to_string();
                warn(&format!("jwt_auth_failed error={error}"));
                self.record("auth.failure", None, json!({"error": error}));
                anonymous()
            }
        }
    }
}

/// The claim of that `name`, which may be the path to one below others, as
/// `custom.roles`.
///
/// Cloudflare Access puts what an identity provider says below `custom`. A name
/// may have dots of its own, as that of `https://example.com/roles`: a claim
/// whose name is all that is left of the path comes first.
fn claim<'a>(claims: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    let (mut claims, mut name) = (claims, name);
    loop {
        if let Some(claim) = claims.get(name) {
            return Some(claim);
        }
        let (first, below) = name.split_once('.')?;
        claims = claims.get(first)?.as_object()?;
        name = below;
    }
}

#[async_trait]
impl IdentityProvider for LocalIdentityProvider {
    async fn authenticate(&self, request: &AuthRequest) -> Result<Option<Principal>, AuthError> {
        self.resolve(request).await.map(Some)
    }
}

/// Reads the claim that confines an admin to one session. A malformed one, null
/// included, refuses the token: the issuer meant to confine its bearer, who
/// must not become an admin of every session instead.
fn admin_session_scope(claim: Option<&Value>) -> Result<Option<String>, JwtError> {
    let Some(claim) = claim else {
        return Ok(None);
    };
    let text = strip(claim.as_str().unwrap_or_default());
    let valid = (1..=MAX_SESSION_SCOPE_BYTES).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
    if valid {
        Ok(Some(text.to_owned()))
    } else {
        Err(JwtError::Claim("invalid admin_session_scope claim"))
    }
}
