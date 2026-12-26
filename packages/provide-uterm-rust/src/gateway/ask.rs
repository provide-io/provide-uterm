// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Asking a server something over HTTP, for an SSH gateway and for the
//! commands about SSH keys.
//!
//! A credential goes to the server that was named and to nobody else: no proxy
//! of the environment is used, no redirect followed, and the certificate always
//! checked.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use provide_telemetry::get_logger;
use reqwest::header::{ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE};
use reqwest::{redirect, Method, StatusCode};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};
use serde_json::Value;
use thiserror::Error;

use super::LOGGER;
use crate::client::wsconn::tls_config;
use crate::serverauth::gateway_pass::{is_safe_origin, pass_audience, AudienceError};

/// How long the server has to answer.
pub(crate) const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// How much it may say.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// Why a server cannot be asked at all.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServerAddressError {
    /// It is no address of a server.
    #[error("the server's address {0}")]
    Url(#[from] AudienceError),
    /// What is sent could be read on the way.
    #[error("the server's address must be https, unless its host is loopback")]
    Unsafe,
    /// The file of the authority cannot be used.
    #[error("{path}: {reason}")]
    Authority {
        /// The file.
        path: String,
        /// What is wrong with it.
        reason: String,
    },
    /// There is nothing to check certificates with.
    #[error("cannot check certificates: {0}")]
    Tls(String),
}

/// The server could not be asked, or what it said is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("no answer")]
pub(crate) struct NoAnswer;

/// One server, by its address.
#[derive(Debug, Clone)]
pub(crate) struct Server {
    /// The origin, which a pass names.
    pub(crate) origin: String,
    /// The origin and the path that the server has below it.
    pub(crate) base: String,
    pub(crate) tls: Arc<ClientConfig>,
    http: reqwest::Client,
    timeout: Duration,
}

impl Server {
    /// The server at `url`, whose certificate is checked against the authority
    /// in the file `ca` alone if there is one.
    pub(crate) fn new(url: &str, ca: Option<&Path>) -> Result<Self, ServerAddressError> {
        let origin = pass_audience(url)?;
        if !is_safe_origin(&origin) {
            return Err(ServerAddressError::Unsafe);
        }
        let path = url
            .splitn(4, '/')
            .nth(3)
            .unwrap_or_default()
            .trim_end_matches('/');
        let base = if path.is_empty() {
            origin.clone()
        } else {
            format!("{origin}/{path}")
        };
        let tls = authority(ca)?;
        let http = http_client(&tls).map_err(|e| ServerAddressError::Tls(e.to_string()))?;
        Ok(Self {
            origin,
            base,
            tls,
            http,
            timeout: ANSWER_TIMEOUT,
        })
    }

    #[cfg(test)]
    pub(super) fn waiting(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    pub(super) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// The status and the JSON of the answer to a request at `path`.
    pub(crate) async fn ask(
        &self,
        method: Method,
        path: &str,
        authorization: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), NoAnswer> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(AUTHORIZATION, authorization)
            // What is compressed could be short and still fill the memory.
            .header(ACCEPT_ENCODING, "identity");
        if let Some(body) = body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let answer = tokio::time::timeout(self.timeout, read(request)).await;
        answer.unwrap_or(Err("timeout")).map_err(|error| {
            get_logger(Some(LOGGER)).warn(&format!("gateway_no_answer error={error}"));
            NoAnswer
        })
    }
}

async fn read(request: reqwest::RequestBuilder) -> Result<(u16, Value), &'static str> {
    let mut response = request.send().await.map_err(|_| "connection")?;
    let encoding = response.headers().get(CONTENT_ENCODING);
    if encoding.is_some_and(|encoding| encoding.as_bytes() != b"identity") {
        return Err("encoding");
    }
    let mut content = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "connection")? {
        if chunk.len() > MAX_ANSWER_BYTES - content.len() {
            return Err("size");
        }
        content.extend_from_slice(&chunk);
    }
    let status = response.status();
    let answer = match serde_json::from_slice(&content) {
        // Who does not know a path says so in words of their own.
        Err(_) if status == StatusCode::NOT_FOUND => Value::Null,
        answer => answer.map_err(|_| "json")?,
    };
    Ok((status.as_u16(), answer))
}

#[allow(
    clippy::disallowed_methods,
    reason = "a program of its own: whoever runs it names the server"
)]
fn http_client(tls: &Arc<ClientConfig>) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .tls_backend_preconfigured((**tls).clone())
        .redirect(redirect::Policy::none())
        .no_proxy()
        .build()
}

/// The configuration that checks a certificate against the platform's
/// authorities, or against those in `ca` alone.
fn authority(ca: Option<&Path>) -> Result<Arc<ClientConfig>, ServerAddressError> {
    let unusable = |error: rustls::Error| ServerAddressError::Tls(error.to_string());
    let shared = tls_config().map_err(unusable)?;
    let Some(path) = ca else {
        return Ok(shared);
    };
    let failed = |reason: String| ServerAddressError::Authority {
        path: path.display().to_string(),
        reason,
    };
    let pem = fs::read(path).map_err(|error| failed(error.to_string()))?;
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&pem) {
        let certificate = certificate.map_err(|error| failed(error.to_string()))?;
        let added = roots.add(certificate);
        added.map_err(|error| failed(error.to_string()))?;
    }
    if roots.is_empty() {
        return Err(failed("holds no certificate".to_owned()));
    }
    let provider = Arc::clone(shared.crypto_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(unusable)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}
