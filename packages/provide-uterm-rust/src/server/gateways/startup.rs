// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whether a server can keep what it promises a gateway.

use crate::controlplane::sqlite::resolve_database_path;
use crate::serverauth::gateway_pass::{is_safe_origin, pass_audience, AudienceError};
use crate::serverconfig::{is_loopback_host, ControlPlaneBackend, Secret, UtermServerConfig};

/// Why a server with gateways must not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewaySettingsError {
    /// Nobody wrote its address.
    #[error(
        "auth.gateways needs server.public_base_url written out: a gateway's pass names the server \
         it is for (--host and --port replace the address by one that is made up)"
    )]
    AssumedAddress,
    /// Its address names no server.
    #[error("auth.gateways: server.public_base_url {0}")]
    Address(#[from] AudienceError),
    /// Passes would travel in the clear.
    #[error("auth.gateways needs server.public_base_url to be https, unless its host is loopback")]
    Cleartext,
    /// It would forget the keys.
    #[error(
        "auth.gateways on a non-loopback bind needs control_plane.backend='sqlite' with a \
         control_plane.database_url on disk: registered keys must survive a restart"
    )]
    ForgottenKeys,
}

/// Refuses a server that could not keep what it promises a gateway.
///
/// A pass names the server it is for, so the server has to know its own address
/// for certain; and a key that is forgotten at a restart is one that somebody
/// else could register again.
///
/// # Errors
/// What is wrong with the configuration.
pub fn validate_gateways(config: &UtermServerConfig) -> Result<(), GatewaySettingsError> {
    if config.auth.gateways.is_empty() {
        return Ok(());
    }
    let server = &config.server;
    if !server.names_public_address() {
        return Err(GatewaySettingsError::AssumedAddress);
    }
    let origin = pass_audience(&server.public_base_url)?;
    if !is_safe_origin(&origin) {
        return Err(GatewaySettingsError::Cleartext);
    }
    if is_loopback_host(&server.host) {
        return Ok(());
    }
    let plane = &config.control_plane;
    let url = plane.database_url.as_ref().map_or("", Secret::expose);
    let on_disk = resolve_database_path(url).is_ok_and(|path| path != ":memory:");
    if plane.backend == ControlPlaneBackend::Sqlite && on_disk {
        Ok(())
    } else {
        Err(GatewaySettingsError::ForgottenKeys)
    }
}
