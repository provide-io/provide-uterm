// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounded HTTP requests to the services that vouch for a request.

use std::error::Error as _;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Client, RequestBuilder, Response};
use zeroize::Zeroizing;

use super::egress::{check_webhook_address, EgressError, Resolver};
use super::signing::{build_webhook_signature, verify_webhook_signature};
use super::trace::Trace;
use crate::hub::SharedClock;
use crate::pycompat::{float_repr, strip};
use crate::serverconfig::Secret;

/// The largest answer read, in bytes.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// The longest timeout used, whatever is configured.
const MAX_TIMEOUT_S: f64 = 3600.0;

/// The signature of a webhook body, and the time it was made at.
pub(super) const SIGNATURE_HEADER: &str = "x-uterm-signature";
pub(super) const TIMESTAMP_HEADER: &str = "x-uterm-timestamp";

/// Why a webhook or key set gave no usable answer. The messages leave out the
/// URL, which can hold a credential.
#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    /// The address is one no webhook may be on.
    #[error(transparent)]
    Egress(#[from] EgressError),
    /// The request could not be made or answered in time.
    #[error("{0}")]
    Http(String),
    /// The answer is not a success.
    #[error("HTTP status {0}")]
    Status(u16),
    /// The answer is not signed as it must be.
    #[error("response signature verification failed")]
    Unsigned,
    /// The answer is over 1 MiB.
    #[error("the answer is larger than 1 MiB")]
    TooLarge,
    /// The answer is not what it should be.
    #[error("{0}")]
    Response(&'static str),
}

/// A configured timeout, which is known to be at least zero.
pub(super) fn timeout_from(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.min(MAX_TIMEOUT_S)).unwrap_or(Duration::ZERO)
}

/// The headers and body of an answer.
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    /// A header, if it is there and is text.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// Refuses an answer that lacks a fresh signature over its own bytes: with
    /// a secret, whoever is between the server and the service cannot answer
    /// for it. Without one there is nothing to verify against.
    pub(super) fn require_signature(
        &self,
        secret: Option<&Secret>,
        clock: &SharedClock,
    ) -> Result<(), WebhookError> {
        let Some(secret) = configured(secret) else {
            return Ok(());
        };
        let signature = self.header(SIGNATURE_HEADER);
        let timestamp = self.header(TIMESTAMP_HEADER);
        let now = clock.wall();
        if verify_webhook_signature(secret.expose(), &self.body, signature, timestamp, now) {
            Ok(())
        } else {
            Err(WebhookError::Unsigned)
        }
    }
}

/// An HTTP client that follows no redirect, reads a bounded answer, and,
/// given a resolver, never connects to a metadata address.
pub(crate) struct HttpClient {
    timeout: Duration,
    guard: Option<Arc<dyn Resolver>>,
    client: OnceLock<Client>,
}

impl HttpClient {
    pub(crate) fn new(timeout: Duration, guard: Option<Arc<dyn Resolver>>) -> Self {
        Self {
            timeout,
            guard,
            client: OnceLock::new(),
        }
    }

    fn client(&self) -> Result<&Client, WebhookError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        // The crate's one TLS configuration: the platform verifier over the
        // aws-lc-rs provider.
        let tls = crate::client::wsconn::tls_config()
            .map_err(|error| WebhookError::Http(format!("TLS is unavailable: {error}")))?;
        let mut builder = Client::builder()
            .tls_backend_preconfigured((*tls).clone())
            .redirect(redirect::Policy::none())
            .timeout(self.timeout);
        if let Some(resolver) = &self.guard {
            builder = builder.dns_resolver(Arc::new(GuardedDns(resolver.clone())));
        }
        let client = builder.build().map_err(|error| describe(&error))?;
        Ok(self.client.get_or_init(|| client))
    }

    pub(super) async fn get(&self, url: &str) -> Result<Vec<u8>, WebhookError> {
        Ok(send(self.client()?.get(url)).await?.body)
    }

    pub(crate) async fn post(
        &self,
        url: &str,
        headers: HeaderMap,
        body: Vec<u8>,
    ) -> Result<Reply, WebhookError> {
        send(self.client()?.post(url).headers(headers).body(body)).await
    }
}

async fn send(request: RequestBuilder) -> Result<Reply, WebhookError> {
    let mut response: Response = request.send().await.map_err(|error| describe(&error))?;
    if !response.status().is_success() {
        return Err(WebhookError::Status(response.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| describe(&error))? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(WebhookError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    let headers = std::mem::take(response.headers_mut());
    Ok(Reply {
        status: response.status().as_u16(),
        headers,
        body,
    })
}

/// An HTTP error with its causes and without its URL.
fn describe(error: &reqwest::Error) -> WebhookError {
    let mut text = if error.is_timeout() {
        "timed out".to_owned()
    } else {
        "request failed".to_owned()
    };
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    WebhookError::Http(text)
}

/// Resolves a name when a connection is made, and refuses it if any of its
/// addresses is blocked. The check made before a request can be outrun by a
/// record that changes; this one is on the addresses actually used.
struct GuardedDns(Arc<dyn Resolver>);

impl Resolve for GuardedDns {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = self.0.clone();
        Box::pin(async move {
            let addresses = resolver.resolve(name.as_str()).await?;
            for address in &addresses {
                check_webhook_address(*address, name.as_str())?;
            }
            // The port is a placeholder: the client sets the URL's.
            let sockets = addresses.into_iter().map(|ip| SocketAddr::new(ip, 0));
            Ok(Box::new(sockets) as Addrs)
        })
    }
}

/// The headers of a JSON webhook request: signed when there is a secret, and
/// part of the current trace.
pub(super) fn signed_headers(
    secret: Option<&Secret>,
    body: &[u8],
    clock: &SharedClock,
) -> Result<HeaderMap, WebhookError> {
    let mut headers = HeaderMap::new();
    let json = HeaderValue::from_static("application/json");
    headers.insert(axum::http::header::CONTENT_TYPE, json);
    if let Some(secret) = configured(secret) {
        let timestamp = float_repr(clock.wall());
        let signature = Zeroizing::new(build_webhook_signature(secret.expose(), body, &timestamp));
        let value = |text: &str| {
            HeaderValue::from_str(text).map_err(|_| WebhookError::Response("unusable header"))
        };
        headers.insert(TIMESTAMP_HEADER, value(&timestamp)?);
        headers.insert(SIGNATURE_HEADER, value(&signature)?);
    }
    Trace::current().add_to(&mut headers);
    Ok(headers)
}

/// The secret, unless it is blank.
fn configured(secret: Option<&Secret>) -> Option<&Secret> {
    secret.filter(|secret| !strip(secret.expose()).is_empty())
}
