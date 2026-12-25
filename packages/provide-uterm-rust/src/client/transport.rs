// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The HTTP layer under [`HijackClient`](super::HijackClient).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use reqwest::header::HeaderMap;
use reqwest::{redirect, Method, Url};
use thiserror::Error;

use super::{error_chain, wsconn};

/// Bound on establishing a TCP and TLS connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// One request, fully built: a transport sends it as it stands.
#[derive(Clone)]
pub struct HttpRequest {
    /// The method.
    pub method: Method,
    /// The absolute URL, query included.
    pub url: Url,
    /// Every header the library sets, credentials included.
    pub headers: HeaderMap,
    /// The JSON body, when there is one.
    pub body: Option<Vec<u8>>,
    /// Deadline for the whole exchange. The client enforces it as well.
    pub timeout: Duration,
    /// Largest body to accept.
    pub max_response_bytes: usize,
}

/// Header values and the URL's credentials and query are left out.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("path", &self.url.path())
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("body_bytes", &self.body.as_ref().map(Vec::len))
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// What came back.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// The HTTP status.
    pub status: u16,
    /// The raw body.
    pub body: Vec<u8>,
}

/// The body can carry credentials, so only its size is shown.
impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Why no usable response arrived. Messages never contain the URL.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    /// The deadline passed.
    #[error("request timed out")]
    Timeout,
    /// The body is larger than the client accepts.
    #[error("response body exceeds {0} bytes")]
    ResponseTooLarge(usize),
    /// Connecting, sending or reading failed.
    #[error("{0}")]
    Failed(String),
}

/// Sends requests for a [`HijackClient`](super::HijackClient).
///
/// Implement it around [`ReqwestTransport`] to observe each raw response, or
/// alone to answer without a network.
pub trait HttpTransport: Send + Sync {
    /// Sends `request` and reads the whole response.
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>>;
}

impl<T: HttpTransport + ?Sized> HttpTransport for Arc<T> {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        (**self).execute(request)
    }
}

/// The default transport: rustls with the platform's trust store, connection
/// reuse, and no redirects (a redirect is an answer, as in the reference).
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Creates the transport.
    ///
    /// # Errors
    ///
    /// When the platform's TLS trust store cannot be set up.
    #[allow(
        clippy::disallowed_methods,
        reason = "a client program: its user names the server"
    )]
    pub fn new() -> Result<Self, TransportError> {
        let tls = wsconn::tls_config().map_err(|e| TransportError::Failed(error_chain(&e)))?;
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured((*tls).clone())
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(failure)?;
        Ok(Self { client })
    }

    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let limit = request.max_response_bytes;
        let mut builder = self
            .client
            .request(request.method, request.url)
            .headers(request.headers)
            .timeout(request.timeout);
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let mut response = builder.send().await.map_err(failure)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failure)? {
            if chunk.len() > limit.saturating_sub(body.len()) {
                return Err(TransportError::ResponseTooLarge(limit));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse { status, body })
    }
}

impl HttpTransport for ReqwestTransport {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(self.send(request))
    }
}

/// The URL is dropped: it can carry credentials and query text.
#[allow(clippy::needless_pass_by_value)] // `map_err` callback; `without_url` consumes it.
fn failure(error: reqwest::Error) -> TransportError {
    if error.is_timeout() {
        TransportError::Timeout
    } else {
        TransportError::Failed(error_chain(&error.without_url()))
    }
}
