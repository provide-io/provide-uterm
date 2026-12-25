// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! TLS for `wss://`: the crate's one client configuration, optionally trusting
//! a private CA as well. Certificates are always verified.

use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use rustls::ClientConfig;
use rustls_platform_verifier::Verifier;

use crate::client::wsconn::tls_config;

use super::error::TransportError;

/// The shared TLS configuration, or a copy of it that trusts the certificates
/// in `extra_roots_pem` on top of the platform's. Reads the platform's trust
/// store, so call it off the async runtime.
pub(crate) fn client_config(extra_roots_pem: &[u8]) -> Result<Arc<ClientConfig>, TransportError> {
    let shared =
        tls_config().map_err(|error| TransportError::Other(format!("tls setup: {error}")))?;
    if extra_roots_pem.is_empty() {
        return Ok(shared);
    }
    let invalid = |reason: String| TransportError::invalid("ws.extra_roots_pem", reason);
    let roots = CertificateDer::pem_slice_iter(extra_roots_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    if roots.is_empty() {
        return Err(invalid("no certificate found".to_owned()));
    }
    let provider = Arc::clone(shared.crypto_provider());
    let verifier = Verifier::new_with_extra_roots(roots, provider)
        .map_err(|error| invalid(error.to_string()))?;
    let mut config = ClientConfig::clone(&shared);
    // "Dangerous" is rustls's name for choosing the verifier; this one checks
    // everything the platform's does.
    config
        .dangerous()
        .set_certificate_verifier(Arc::new(verifier));
    Ok(Arc::new(config))
}
