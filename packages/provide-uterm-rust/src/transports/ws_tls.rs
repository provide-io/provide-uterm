// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! TLS for `wss://`: certificate verification against the platform's root
//! store, always.

use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};

use super::error::TransportError;

/// Builds the TLS configuration, trusting the platform's roots plus the
/// certificates in `extra_roots_pem`. Reads the root store from disk or the
/// OS keychain, so call it off the async runtime.
pub(super) fn client_config(extra_roots_pem: &[u8]) -> Result<Arc<ClientConfig>, TransportError> {
    let mut roots = RootCertStore::empty();
    // Unreadable platform roots are not fatal by themselves: a caller with a
    // private CA needs none. Fewer roots only ever means trusting less.
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    for certificate in CertificateDer::pem_slice_iter(extra_roots_pem) {
        let added = certificate
            .map_err(|error| error.to_string())
            .and_then(|der| roots.add(der).map_err(|error| error.to_string()));
        added.map_err(|reason| TransportError::invalid("ws.extra_roots_pem", reason))?;
    }
    if roots.is_empty() {
        return Err(TransportError::Other(
            "no trusted root certificates found on this system".to_owned(),
        ));
    }
    // Deprecated only for lacking post-quantum key exchange. The alternative,
    // aws-lc-rs, needs a C toolchain this crate does not otherwise ask for.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| TransportError::Other(format!("tls setup: {error}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}
