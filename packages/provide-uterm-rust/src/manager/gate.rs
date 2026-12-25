// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Spawn policy: an external party may veto an agent before it starts.

use std::fmt;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use url::Url;

use super::config::POLICY_WEBHOOK_TIMEOUT_S;
use super::models::{object, Object};
use super::{log, BoxFuture};
use crate::hub::{new_real_clock, SharedClock};
use crate::pycompat::{display_url, dumps_map, DumpsOptions};
use crate::serverauth::{Egress, HttpClient, WebhookError};
use crate::serverconfig::Secret;

/// Decides whether an agent may be spawned.
pub trait AgentSpawnPolicyGate: Send + Sync {
    /// Returns `true` to allow the spawn. Any failure must return `false`.
    fn intercept_spawn<'a>(
        &'a self,
        agent_id: &'a str,
        config_path: &'a str,
        raw_config: &'a Object,
    ) -> BoxFuture<'a, bool>;
}

/// Allows every spawn.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpSpawnPolicyGate;

impl AgentSpawnPolicyGate for NoOpSpawnPolicyGate {
    fn intercept_spawn<'a>(&'a self, _: &'a str, _: &'a str, _: &'a Object) -> BoxFuture<'a, bool> {
        Box::pin(std::future::ready(true))
    }
}

/// Why a webhook gate could not be built.
#[derive(Debug, thiserror::Error)]
pub enum GateError {
    /// The URL is not an absolute HTTP(S) one.
    #[error("spawn policy webhook URL must be an absolute http or https URL")]
    Url,
    /// The timeout is not a finite number of seconds.
    #[error("spawn policy webhook timeout must be a finite number of seconds")]
    Timeout,
}

/// Asks a webhook, over a signed request, whether each spawn may proceed.
/// Anything but a `200` whose body says `"allow": true` is a refusal, and the
/// answer has to come from the webhook itself: no redirect is followed, and
/// with a secret the answer has to be signed, as those of the server's webhooks
/// are.
pub struct WebhookSpawnPolicyGate {
    url: String,
    host: String,
    secret: Secret,
    timeout: Duration,
    client: HttpClient,
    clock: SharedClock,
}

/// Neither the secret nor the URL (which may embed credentials) is printed.
impl fmt::Debug for WebhookSpawnPolicyGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSpawnPolicyGate")
            .field("host", &self.host)
            .field("signed", &!self.secret.expose().is_empty())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl WebhookSpawnPolicyGate {
    /// Builds a gate whose requests leave by `egress`. An empty `secret` sends
    /// unsigned requests and takes unsigned answers; a timeout of zero or less means the default. It
    /// covers all of a request, from the name lookup on.
    ///
    /// # Errors
    ///
    /// [`GateError`] when the URL or timeout is unusable.
    pub fn new(url: &str, secret: &str, timeout_s: f64, egress: Egress) -> Result<Self, GateError> {
        let parsed = Url::parse(url).map_err(|_| GateError::Url)?;
        let host = parsed
            .host_str()
            .filter(|_| matches!(parsed.scheme(), "http" | "https"));
        let timeout_s = if timeout_s <= 0.0 {
            POLICY_WEBHOOK_TIMEOUT_S
        } else {
            timeout_s
        };
        let timeout = Duration::try_from_secs_f64(timeout_s).map_err(|_| GateError::Timeout)?;
        Ok(Self {
            url: url.to_owned(),
            host: host.ok_or(GateError::Url)?.to_owned(),
            secret: Secret::from(secret),
            timeout,
            client: HttpClient::new(timeout, egress),
            clock: new_real_clock(),
        })
    }

    /// Tells how old an answer's signature is by `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: SharedClock) -> Self {
        self.clock = clock;
        self
    }

    /// How long the webhook has to answer.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    async fn ask(&self, body: String) -> Result<bool, WebhookError> {
        let mut headers = HeaderMap::new();
        let secret = self.secret.expose();
        if !secret.is_empty() {
            let unusable = |_| WebhookError::Response("the request cannot be signed");
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(unusable)?;
            mac.update(body.as_bytes());
            let digest = hex::encode(mac.finalize().into_bytes());
            let signature = HeaderValue::from_str(&format!("sha256={digest}"))
                .map_err(|_| WebhookError::Response("the request cannot be signed"))?;
            headers.insert("x-signature", signature);
        }
        let answer = self.client.post(&self.url, headers, body.into()).await?;
        if answer.status != StatusCode::OK {
            return Err(WebhookError::Status(answer.status));
        }
        answer.require_signature(Some(&self.secret), &self.clock)?;
        let answer: Value = serde_json::from_slice(&answer.body)
            .map_err(|_| WebhookError::Response("the answer is not JSON"))?;
        Ok(answer.get("allow") == Some(&Value::Bool(true)))
    }
}

impl AgentSpawnPolicyGate for WebhookSpawnPolicyGate {
    fn intercept_spawn<'a>(
        &'a self,
        agent_id: &'a str,
        config_path: &'a str,
        raw_config: &'a Object,
    ) -> BoxFuture<'a, bool> {
        let payload = object! {
            "agent_id": agent_id,
            "config_path": config_path,
            "raw_config": raw_config,
        };
        let body = dumps_map(&payload, &DumpsOptions::CANONICAL);
        Box::pin(async move {
            self.ask(body).await.unwrap_or_else(|error| {
                let fields = json!({"url": display_url(&self.url), "error": error.to_string()});
                log::warn("spawn_policy_webhook_failed", fields);
                false
            })
        })
    }
}
