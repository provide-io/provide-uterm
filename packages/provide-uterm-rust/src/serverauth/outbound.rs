// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounded HTTP requests to the services that vouch for a request.

use std::error::Error as _;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Client, Proxy, RequestBuilder, Response};
use url::Url;
use zeroize::Zeroizing;

use super::egress::EgressError;
use super::route::{Egress, Route, Way};
use super::signing::{build_webhook_signature, verify_webhook_signature};
use super::trace::Trace;
use crate::hub::SharedClock;
use crate::pycompat::{float_repr, strip};
use crate::serverconfig::Secret;

/// The largest answer read, in bytes, unless a client says otherwise.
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
    /// The answer is over the limit, which is 1 MiB unless said otherwise.
    #[error("the answer is too large")]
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
    pub(crate) fn require_signature(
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

/// Connects to the addresses of a route, whatever name is asked for.
struct Pinned(Vec<IpAddr>);

impl Resolve for Pinned {
    fn resolve(&self, _: Name) -> Resolving {
        // The port is a placeholder: the client sets the URL's.
        let sockets: Vec<SocketAddr> = self.0.iter().map(|ip| SocketAddr::new(*ip, 0)).collect();
        Box::pin(async move { Ok(Box::new(sockets.into_iter()) as Addrs) })
    }
}

/// A client that follows no redirect, connects to the addresses of the way and
/// nowhere else, and asks no proxy that the environment names.
///
/// This is the one place where the client of a webhook is made. `clippy.toml`
/// refuses others, so that a new webhook cannot forget any of this.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place that makes the clients of webhooks"
)]
pub(crate) fn client_along(timeout: Duration, way: &Way) -> Result<Client, WebhookError> {
    // The crate's one TLS configuration: the platform verifier over the
    // aws-lc-rs provider.
    let tls = crate::client::wsconn::tls_config()
        .map_err(|error| WebhookError::Http(format!("TLS is unavailable: {error}")))?;
    let mut builder = Client::builder()
        .tls_backend_preconfigured((*tls).clone())
        .redirect(redirect::Policy::none())
        .timeout(timeout)
        .no_proxy()
        .dns_resolver(Arc::new(Pinned(way.addresses.clone())));
    if let Some(proxy) = &way.proxy {
        if way.addresses.is_empty() {
            return Err(WebhookError::Http("the egress proxy has no address".into()));
        }
        // Its error would quote the URL.
        let proxy = Proxy::all(proxy.expose_url())
            .map_err(|_| WebhookError::Http("the egress proxy is unusable".into()))?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|error| describe(&error))
}

fn json(request: RequestBuilder, headers: HeaderMap, body: Vec<u8>) -> RequestBuilder {
    let request = request.headers(headers);
    request.header(CONTENT_TYPE, "application/json").body(body)
}

/// Posts JSON once along a route, with a connection of its own, and returns the
/// status of the answer. The body of the answer is not read.
pub(crate) async fn post_along(
    route: &Route,
    timeout: Duration,
    headers: HeaderMap,
    body: Vec<u8>,
) -> Result<u16, WebhookError> {
    let request = client_along(timeout, &route.way)?.post(route.url.clone());
    let response = json(request, headers, body).send().await;
    Ok(response
        .map_err(|error| describe(&error))?
        .status()
        .as_u16())
}

/// Asks one of the operator's services. Before every request its address is
/// checked, and the request goes to what was checked. No redirect is followed,
/// and the answer is bounded.
pub(crate) struct HttpClient {
    timeout: Duration,
    egress: Egress,
    /// The last client, which has open connections, and the way it goes.
    kept: Mutex<Option<(Way, Client)>>,
}

impl HttpClient {
    pub(crate) fn new(timeout: Duration, egress: Egress) -> Self {
        Self {
            timeout,
            egress,
            kept: Mutex::new(None),
        }
    }

    /// A client for this URL, and the URL to give it. The connections of the
    /// one before are used again unless the way is another.
    async fn along(&self, url: &str) -> Result<(Client, Url), WebhookError> {
        let Route { url, way } = self.egress.operator_route(url).await?;
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, client)) = kept.as_ref().filter(|(kept, _)| *kept == way) {
            return Ok((client.clone(), url));
        }
        let client = client_along(self.timeout, &way)?;
        *kept = Some((way, client.clone()));
        Ok((client, url))
    }

    pub(crate) async fn get(&self, url: &str, headers: HeaderMap) -> Result<Reply, WebhookError> {
        self.in_time(async {
            let (client, url) = self.along(url).await?;
            self.send(client.get(url).headers(headers)).await
        })
        .await
    }

    /// Posts JSON.
    pub(crate) async fn post(
        &self,
        url: &str,
        headers: HeaderMap,
        body: Vec<u8>,
    ) -> Result<Reply, WebhookError> {
        self.in_time(async {
            let (client, url) = self.along(url).await?;
            self.send(json(client.post(url), headers, body)).await
        })
        .await
    }

    /// Posts JSON to a service whose answer says nothing: of that only the
    /// status counts, and no more is read.
    pub(crate) async fn tell(
        &self,
        url: &str,
        headers: HeaderMap,
        body: Vec<u8>,
    ) -> Result<(), WebhookError> {
        self.in_time(async {
            let (client, url) = self.along(url).await?;
            answered(json(client.post(url), headers, body)).await
        })
        .await
        .map(drop)
    }

    /// `asking`, which has the timeout for all of it, from the name lookup on.
    async fn in_time<T>(
        &self,
        asking: impl Future<Output = Result<T, WebhookError>>,
    ) -> Result<T, WebhookError> {
        let answer = tokio::time::timeout(self.timeout, asking).await;
        answer.unwrap_or_else(|_| Err(WebhookError::Http("timed out".to_owned())))
    }

    async fn send(&self, request: RequestBuilder) -> Result<Reply, WebhookError> {
        let mut response = answered(request).await?;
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
}

/// The answer to a request, if it is a success.
async fn answered(request: RequestBuilder) -> Result<Response, WebhookError> {
    let response = request.send().await.map_err(|error| describe(&error))?;
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(WebhookError::Status(response.status().as_u16()))
    }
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

/// The headers of a webhook request: signed when there is a secret, and
/// part of the current trace.
pub(super) fn signed_headers(
    secret: Option<&Secret>,
    body: &[u8],
    clock: &SharedClock,
) -> Result<HeaderMap, WebhookError> {
    let mut headers = HeaderMap::new();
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

/// The headers of a request with a bearer token, if there is one.
#[cfg_attr(mutation_slice, allow(dead_code))]
pub(crate) fn bearer_headers(token: Option<&Secret>) -> Result<HeaderMap, WebhookError> {
    let mut headers = HeaderMap::new();
    if let Some(token) = token.filter(|token| !token.expose().is_empty()) {
        let value = HeaderValue::from_str(&format!("Bearer {}", token.expose()));
        let mut value = value.map_err(|_| WebhookError::Response("unusable token"))?;
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    Ok(headers)
}

/// The secret, unless it is blank.
fn configured(secret: Option<&Secret>) -> Option<&Secret> {
    secret.filter(|secret| !strip(secret.expose()).is_empty())
}
