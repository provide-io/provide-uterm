// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Spawn policy: an external party may veto an agent before it starts.

use std::fmt;
use std::time::Duration;

use hmac::{Hmac, Mac};
use reqwest::header::CONTENT_TYPE;
use reqwest::{redirect, Client, StatusCode, Url};
use serde_json::Value;
use sha2::Sha256;

use super::config::POLICY_WEBHOOK_TIMEOUT_S;
use super::models::{object, Object};
use super::BoxFuture;
use crate::client::wsconn::tls_config;
use crate::pycompat::{dumps_map, DumpsOptions};

/// Largest webhook answer read.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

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
    /// The TLS configuration could not be built.
    #[error("spawn policy webhook TLS: {0}")]
    Tls(#[source] rustls::Error),
    /// The HTTP client could not be set up.
    #[error("spawn policy webhook client: {0}")]
    Client(#[source] reqwest::Error),
}

/// Asks a webhook, over a signed request, whether each spawn may proceed.
/// Anything but a `200` whose body says `"allow": true` is a refusal.
pub struct WebhookSpawnPolicyGate {
    url: Url,
    secret: String,
    timeout: Duration,
    client: Client,
}

/// Neither the secret nor the URL (which may embed credentials) is printed.
impl fmt::Debug for WebhookSpawnPolicyGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSpawnPolicyGate")
            .field("host", &self.url.host_str())
            .field("signed", &!self.secret.is_empty())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl WebhookSpawnPolicyGate {
    /// Builds a gate. An empty `secret` sends unsigned requests; a timeout of
    /// zero or less means the default.
    ///
    /// # Errors
    ///
    /// [`GateError`] when the URL or timeout is unusable.
    #[allow(
        clippy::disallowed_methods,
        reason = "the management tier is outside the egress guard, as in the reference"
    )]
    pub fn new(url: &str, secret: &str, timeout_s: f64) -> Result<Self, GateError> {
        let url = Url::parse(url).map_err(|_| GateError::Url)?;
        if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
            return Err(GateError::Url);
        }
        let timeout_s = if timeout_s <= 0.0 {
            POLICY_WEBHOOK_TIMEOUT_S
        } else {
            timeout_s
        };
        let timeout = Duration::try_from_secs_f64(timeout_s).map_err(|_| GateError::Timeout)?;
        // A redirect would send the signed request, and the config in it, to
        // a host the operator did not name.
        let tls = tls_config().map_err(GateError::Tls)?;
        let client = Client::builder()
            .tls_backend_preconfigured((*tls).clone())
            .timeout(timeout)
            .redirect(redirect::Policy::none())
            .build()
            .map_err(GateError::Client)?;
        Ok(Self {
            url,
            secret: secret.to_owned(),
            timeout,
            client,
        })
    }

    /// How long the webhook has to answer.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    async fn ask(&self, body: String) -> Option<bool> {
        let mut request = self
            .client
            .post(self.url.clone())
            .header(CONTENT_TYPE, "application/json");
        if !self.secret.is_empty() {
            let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes()).ok()?;
            mac.update(body.as_bytes());
            let digest = hex::encode(mac.finalize().into_bytes());
            request = request.header("X-Signature", format!("sha256={digest}"));
        }
        let mut response = request.body(body).send().await.ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let mut raw = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if raw.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return None;
            }
            raw.extend_from_slice(&chunk);
        }
        let answer: Value = serde_json::from_slice(&raw).ok()?;
        answer.get("allow")?.as_bool()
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
        Box::pin(async move { self.ask(body).await.unwrap_or(false) })
    }
}
