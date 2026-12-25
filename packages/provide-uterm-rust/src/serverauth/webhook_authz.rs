// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Authorization by an external policy engine.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::authorization::{AuthorizationProvider, Capability};
use super::egress::{assert_webhook_target_allowed, Resolver};
use super::object;
use super::outbound::{
    configured, signed_headers, timeout_from, HttpClient, WebhookError, SIGNATURE_HEADER,
    TIMESTAMP_HEADER,
};
use super::principal::Principal;
use super::roles::Role;
use super::signing::verify_webhook_signature;
use crate::hub::SharedClock;
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::serverconfig::{ConnectionProfile, Secret, SessionDefinition};

/// How a [`WebhookAuthorizationProvider`] asks.
#[derive(Debug, Clone)]
pub struct WebhookAuthzOptions {
    /// The policy engine.
    pub url: String,
    /// The shared secret that signs requests and answers.
    pub secret: Option<Secret>,
    /// The longest to wait, in seconds.
    pub timeout_s: f64,
    /// Whether an answer must be signed. Without a secret none can be.
    pub require_signed_response: bool,
}

impl WebhookAuthzOptions {
    /// The reference's defaults: no secret, 2 seconds.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            secret: None,
            timeout_s: 2.0,
            require_signed_response: true,
        }
    }
}

/// An [`AuthorizationProvider`] that asks a webhook about every decision.
/// Anything but a clear yes is a no: a blocked address, a timeout, a status
/// other than 200, a missing signature or an answer of the wrong form.
pub struct WebhookAuthorizationProvider {
    options: WebhookAuthzOptions,
    http: HttpClient,
    resolver: Arc<dyn Resolver>,
    clock: SharedClock,
}

impl fmt::Debug for WebhookAuthorizationProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookAuthorizationProvider")
            .finish_non_exhaustive()
    }
}

impl WebhookAuthorizationProvider {
    /// A provider. `resolver` finds the engine's address, and is asked again
    /// for each connection.
    #[must_use]
    pub fn new(
        options: WebhookAuthzOptions,
        resolver: Arc<dyn Resolver>,
        clock: SharedClock,
    ) -> Self {
        Self {
            http: HttpClient::new(timeout_from(options.timeout_s), Some(resolver.clone())),
            options,
            resolver,
            clock,
        }
    }

    async fn ask(&self, question: &Value) -> Result<Map<String, Value>, WebhookError> {
        let options = &self.options;
        let body = dumps(question, &DumpsOptions::COMPACT).into_bytes();
        let headers = signed_headers(options.secret.as_ref(), &body, &self.clock)?;
        assert_webhook_target_allowed(&options.url, self.resolver.as_ref()).await?;
        let reply = self.http.post(&options.url, headers, body).await?;
        if let Some(secret) = configured(options.secret.as_ref()) {
            let signature = reply.header(SIGNATURE_HEADER);
            let timestamp = reply.header(TIMESTAMP_HEADER);
            let now = self.clock.wall();
            let secret = secret.expose();
            if options.require_signed_response
                && !verify_webhook_signature(secret, &reply.body, signature, timestamp, now)
            {
                return Err(WebhookError::Response(
                    "response signature verification failed",
                ));
            }
        }
        std::str::from_utf8(&reply.body)
            .ok()
            .and_then(|text| loads(text).ok())
            .and_then(object)
            .ok_or(WebhookError::Response("response is not a JSON object"))
    }

    /// Asks a question and logs why there was no answer.
    async fn answer(&self, question: &Value) -> Map<String, Value> {
        self.ask(question).await.unwrap_or_else(|error| {
            super::warn(&format!("webhook_authz_failed error={error}"));
            Map::new()
        })
    }

    async fn check(&self, principal: &Principal, action: &str, context: Value) -> bool {
        let question = json!({
            "principal": {
                "subject_id": principal.subject_id,
                "roles": role_names(principal),
                "scopes": principal.scopes,
                "claims": principal.claims,
            },
            "action": action,
            "context": context,
        });
        // The reference takes any truthy value, the string "false" included.
        self.answer(&question).await.get("allow") == Some(&Value::Bool(true))
    }

    async fn check_session(
        &self,
        principal: &Principal,
        action: &str,
        session: &SessionDefinition,
    ) -> bool {
        let context = json!({"session_id": session.session_id});
        self.check(principal, action, context).await
    }

    async fn check_profile(
        &self,
        principal: &Principal,
        action: &str,
        profile: &ConnectionProfile,
    ) -> bool {
        let context = json!({"profile_id": profile.profile_id});
        self.check(principal, action, context).await
    }
}

fn role_names(principal: &Principal) -> Vec<&'static str> {
    principal.roles.iter().map(|role| role.as_str()).collect()
}

#[async_trait]
impl AuthorizationProvider for WebhookAuthorizationProvider {
    /// The capabilities the engine lists; names not known here are dropped.
    async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability> {
        let question = json!({"subject_id": principal.subject_id, "action": "capabilities"});
        match self.answer(&question).await.get("capabilities") {
            Some(Value::Array(names)) => {
                let names = names.iter().filter_map(Value::as_str);
                names.filter_map(|name| name.parse().ok()).collect()
            }
            _ => BTreeSet::new(),
        }
    }

    async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool {
        self.check(principal, capability.as_str(), json!({})).await
    }

    /// The engine's word, not the token's: it may have withdrawn the role.
    async fn is_admin(&self, principal: &Principal) -> bool {
        self.check(principal, "admin", json!({})).await
    }

    async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        self.check_session(principal, "session.owner", session)
            .await
    }

    async fn can_read_session(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        self.check_session(principal, "session.read", session).await
    }

    async fn can_read_recording(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        self.check_session(principal, "session.recording.read", session)
            .await
    }

    async fn can_create_session(&self, principal: &Principal) -> bool {
        self.check(principal, "session.control.create", json!({}))
            .await
    }

    async fn can_mutate_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
        action: Capability,
    ) -> bool {
        self.check_session(principal, action.as_str(), session)
            .await
    }

    async fn can_read_profile(&self, principal: &Principal, profile: &ConnectionProfile) -> bool {
        self.check_profile(principal, "profile.read", profile).await
    }

    async fn can_mutate_profile(&self, principal: &Principal, profile: &ConnectionProfile) -> bool {
        self.check_profile(principal, "profile.mutate", profile)
            .await
    }

    async fn resolve_browser_role(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> Role {
        let question = json!({
            "principal": {
                "subject_id": principal.subject_id,
                "roles": role_names(principal),
            },
            "session_id": session.session_id,
            "action": "resolve_role",
        });
        let answer = self.answer(&question).await;
        let role = answer.get("role").and_then(Value::as_str);
        role.and_then(Role::parse).unwrap_or(Role::Viewer)
    }
}
