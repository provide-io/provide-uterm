// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! HTTP requests to addresses that were checked first.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Client, Response};

/// Why a request could not be made. The message leaves out the URL, which can
/// hold a credential.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(super) struct OutboundError(pub(super) String);

impl From<reqwest::Error> for OutboundError {
    fn from(error: reqwest::Error) -> Self {
        let mut text = error.without_url().to_string();
        if text.is_empty() {
            "request failed".clone_into(&mut text);
        }
        Self(text)
    }
}

/// Answers every name with the addresses that were checked.
struct Pinned(Vec<IpAddr>);

impl Resolve for Pinned {
    fn resolve(&self, _: Name) -> Resolving {
        // The port is a placeholder: the client sets the URL's.
        let sockets: Vec<SocketAddr> = self.0.iter().map(|ip| SocketAddr::new(*ip, 0)).collect();
        Box::pin(async move { Ok(Box::new(sockets.into_iter()) as Addrs) })
    }
}

/// A client for one destination, whose name was resolved to `addresses`. It
/// connects there and nowhere else: names are not resolved again, redirects
/// are not followed, and no proxy is asked.
pub(super) fn pinned_client(
    addresses: Vec<IpAddr>,
    timeout: Duration,
) -> Result<Client, OutboundError> {
    let tls = crate::client::wsconn::tls_config()
        .map_err(|error| OutboundError(format!("TLS is unavailable: {error}")))?;
    let client = Client::builder()
        .tls_backend_preconfigured((*tls).clone())
        .redirect(redirect::Policy::none())
        .no_proxy()
        .dns_resolver(Arc::new(Pinned(addresses)))
        .timeout(timeout)
        .build();
    Ok(client?)
}

/// A whole body of at most `limit` bytes.
pub(super) async fn read_capped(
    mut response: Response,
    limit: usize,
) -> Result<Vec<u8>, OutboundError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(OutboundError(format!(
                "the answer is larger than {limit} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
