// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Authentication by an external service.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use axum::http::HeaderValue;
use serde_json::{json, Map, Value};
use subtle::ConstantTimeEq;

use super::outbound::{
    signed_headers, timeout_from, HttpClient, Reply, WebhookError, SIGNATURE_HEADER,
    TIMESTAMP_HEADER,
};
use super::principal::{AuditEvent, AuditHook, AuthError, IdentityProvider, Principal};
use super::request::AuthRequest;
use super::roles::{filter_known_roles, Role};
use super::route::Egress;
use super::signing::{verify_webhook_signature, ReplayCache, REPLAY_CACHE_MAX_ENTRIES};
use super::{object, warn};
use crate::hub::SharedClock;
use crate::people::canonical_tenant_id;
use crate::pycompat::{display_url, dumps, loads, str_value, strip, DumpsOptions};
use crate::serverconfig::Secret;

const NONCE_HEADER: &str = "x-uterm-nonce";

/// How many random bytes a nonce holds.
const NONCE_BYTES: usize = 16;

/// How a [`WebhookIdentityProvider`] asks, and what it makes of the answer.
#[derive(Debug, Clone)]
pub struct WebhookIdpOptions {
    /// The service.
    pub url: String,
    /// The shared secret that signs requests and answers.
    pub secret: Option<Secret>,
    /// The longest to wait, in seconds.
    pub timeout_s: f64,
    /// Whether an answer must be signed.
    pub require_signed_response: bool,
    /// Whether an answer must repeat the request's nonce. One that repeats a
    /// different nonce is always refused.
    pub require_response_nonce: bool,
    /// The headers passed on, in lower case. No other is.
    pub forward_headers: BTreeSet<String>,
    /// The cookies passed on, by exact name. No other is.
    pub forward_cookies: BTreeSet<String>,
}

impl WebhookIdpOptions {
    /// The reference's defaults: refuse on failure, demand a signature, pass
    /// nothing on.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            secret: None,
            timeout_s: 2.0,
            require_signed_response: true,
            require_response_nonce: false,
            forward_headers: BTreeSet::new(),
            forward_cookies: BTreeSet::new(),
        }
    }
}

/// An [`IdentityProvider`] that asks a webhook who a request is from.
pub struct WebhookIdentityProvider {
    options: WebhookIdpOptions,
    http: HttpClient,
    clock: SharedClock,
    audit: Option<AuditHook>,
    replays: Mutex<ReplayCache>,
}

impl fmt::Debug for WebhookIdentityProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookIdentityProvider")
            .finish_non_exhaustive()
    }
}

impl WebhookIdentityProvider {
    /// A provider. `egress` is the way to the service.
    #[must_use]
    pub fn new(
        options: WebhookIdpOptions,
        egress: Egress,
        clock: SharedClock,
        audit: Option<AuditHook>,
    ) -> Self {
        let cache = ReplayCache::new(REPLAY_CACHE_MAX_ENTRIES);
        Self {
            http: HttpClient::new(timeout_from(options.timeout_s), egress),
            options,
            clock,
            audit,
            replays: Mutex::new(cache),
        }
    }

    async fn resolve(&self, request: &AuthRequest) -> Result<Principal, WebhookError> {
        let options = &self.options;
        let nonce = super::random_token(NONCE_BYTES)
            .map_err(|_| WebhookError::Response("no randomness for a nonce"))?;
        let pick = |pairs: &mut dyn Iterator<Item = (&str, &str)>, names: &BTreeSet<String>| {
            let picked = pairs.filter(|(name, _)| names.contains(*name));
            picked
                .map(|(k, v)| (k.to_owned(), json!(v)))
                .collect::<Map<_, _>>()
        };
        let payload = json!({
            "headers": pick(&mut request.headers(), &options.forward_headers),
            "cookies": pick(&mut request.cookies(), &options.forward_cookies),
            "action": "resolve_principal",
            "nonce": nonce,
        });
        let body = dumps(&payload, &DumpsOptions::COMPACT).into_bytes();
        let mut headers = signed_headers(options.secret.as_ref(), &body, &self.clock)?;
        let value =
            HeaderValue::from_str(&nonce).map_err(|_| WebhookError::Response("unusable nonce"))?;
        headers.insert(NONCE_HEADER, value);
        let reply = self.http.post(&options.url, headers, body).await?;
        self.check_origin(&reply)?;
        principal_from_answer(&reply.body, &nonce, options.require_response_nonce)
    }

    /// Checks that the answer is signed and new, before anything in it is
    /// read.
    fn check_origin(&self, reply: &Reply) -> Result<(), WebhookError> {
        let now = self.clock.wall();
        let signature = reply.header(SIGNATURE_HEADER);
        let timestamp = reply.header(TIMESTAMP_HEADER);
        if self.options.require_signed_response {
            let secret = self.options.secret.as_ref().map_or("", Secret::expose);
            if !verify_webhook_signature(secret, &reply.body, signature, timestamp, now) {
                return Err(WebhookError::Response(
                    "webhook IdP response signature verification failed",
                ));
            }
        }
        // Spelled differently, it is the same signature.
        let signature = signature
            .map(|s| strip(s).to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        if let Some(signature) = signature {
            let mut replays = self.replays.lock().unwrap_or_else(PoisonError::into_inner);
            let digest = signature
                .strip_prefix("sha256=")
                .map_or(signature.as_str(), strip);
            if replays.seen_or_record(digest, timestamp, now) {
                return Err(WebhookError::Response(
                    "webhook IdP response replay detected",
                ));
            }
        }
        Ok(())
    }
}

/// The items of a list of strings, and of nothing else.
fn strings(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

/// Reads the principal in an answer. What is not as described is refused, not
/// guessed at: a scope that went missing would widen the grant.
pub(super) fn principal_from_answer(
    body: &[u8],
    nonce: &str,
    require_nonce: bool,
) -> Result<Principal, WebhookError> {
    let refuse = |message| Err(WebhookError::Response(message));
    let text = std::str::from_utf8(body).ok();
    let Some(mut data) = text.and_then(|text| loads(text).ok()).and_then(object) else {
        return refuse("webhook IdP response is not a JSON object");
    };
    match data
        .get("nonce")
        .filter(|nonce| !nonce.is_null())
        .map(str_value)
    {
        Some(echoed) if bool::from(echoed.as_bytes().ct_eq(nonce.as_bytes())) => {}
        Some(_) => return refuse("webhook IdP response nonce missing or mismatched"),
        None if require_nonce => {
            return refuse("webhook IdP response nonce missing or mismatched");
        }
        None => {}
    }
    let subject_id = match data.get("subject_id") {
        Some(Value::String(subject)) if !strip(subject).is_empty() => subject.clone(),
        _ => return refuse("webhook IdP response missing subject_id"),
    };
    let roles = match data.get("roles") {
        None => BTreeSet::from([Role::Viewer]),
        Some(roles) => {
            let Some(names) = strings(roles) else {
                return refuse("webhook IdP response roles must be a list of strings");
            };
            filter_known_roles(names)
        }
    };
    let scopes = match data.get("scopes") {
        None => BTreeSet::new(),
        Some(scopes) => {
            let Some(names) = strings(scopes) else {
                return refuse("webhook IdP response scopes must be a list of strings");
            };
            names.into_iter().map(str::to_owned).collect()
        }
    };
    let claims = match data.remove("claims") {
        None => Map::new(),
        Some(Value::Object(claims)) => claims,
        Some(_) => return refuse("webhook IdP response claims must be an object"),
    };
    let display_name = match data.remove("display_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name),
        Some(_) => return refuse("webhook IdP response display_name must be a string"),
    };
    let tenant_id = match data.remove("tenant_id") {
        None | Some(Value::Null) => None,
        Some(tenant) => {
            // As it is written, or it is no id.
            let tenant = tenant.as_str();
            if tenant.is_none() || tenant.and_then(canonical_tenant_id) != tenant {
                return refuse("webhook IdP response tenant_id must be the id of a tenant");
            }
            tenant.map(str::to_owned)
        }
    };
    Ok(Principal {
        tenant_id,
        scopes,
        claims,
        display_name,
        ..Principal::new(subject_id, roles)
    })
}

#[async_trait]
impl IdentityProvider for WebhookIdentityProvider {
    async fn authenticate(&self, request: &AuthRequest) -> Result<Option<Principal>, AuthError> {
        let error = match self.resolve(request).await {
            Ok(principal) => return Ok(Some(principal)),
            Err(error) => error.to_string(),
        };
        let url = display_url(&self.options.url);
        warn(&format!("webhook_auth_failed url={url} error={error}"));
        if let Some(audit) = &self.audit {
            let detail = json!({"url": url, "error": error});
            audit(AuditEvent {
                action: "auth.webhook_idp_failure",
                principal: None,
                tenant_id: None,
                detail: object(detail).unwrap_or_default(),
            });
        }
        // Whoever it does not vouch for is nobody.
        Ok(None)
    }
}
