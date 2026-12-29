// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The identity provider the server's configuration asks for.

use std::sync::Arc;

use crate::hub::SharedClock;
use crate::pycompat::strip;
use crate::server::{validate_gateways, GatewaySettingsError};
use crate::serverauth::{
    identity_provider_from_config, read_dev_token, validate_startup, ApiKeyStore, AuditHook,
    DevIdpOptions, IdentityProvider, StartupError,
};
use crate::serverconfig::{Secret, UtermServerConfig};

const DEV_TOKEN_MODE: &str = "dev_token";

/// Why there is no identity provider.
#[derive(Debug, thiserror::Error)]
pub enum AuthBuildError {
    /// The development token was issued, and is not where it was written.
    #[error("the development token file cannot be read back")]
    DevToken,
    /// The configuration would authenticate nobody, or everybody.
    #[error(transparent)]
    Config(#[from] StartupError),
    /// The server could not keep what it promises an SSH gateway.
    #[error(transparent)]
    Gateways(#[from] GatewaySettingsError),
}

/// Builds the identity provider of `config`, and the development token when the
/// mode is `dev_token`. That mode is turned into `jwt` in `config`, with the
/// secret the token was signed with. A configuration the server must not start
/// with is refused first, `dev_token` beyond loopback among them.
///
/// # Errors
///
/// [`AuthBuildError`].
pub fn build_authenticator(
    config: &mut UtermServerConfig,
    api_keys: Option<Arc<ApiKeyStore>>,
    dev_idp: &DevIdpOptions,
    clock: SharedClock,
    audit: Option<AuditHook>,
) -> Result<(Arc<dyn IdentityProvider>, Option<Secret>), AuthBuildError> {
    let dev_token = strip(&config.auth.mode).eq_ignore_ascii_case(DEV_TOKEN_MODE);
    validate_startup(config, dev_idp)?;
    validate_gateways(config)?;
    let dev_token = if dev_token {
        let token = read_dev_token(dev_idp.token_path.as_deref());
        Some(token.ok_or(AuthBuildError::DevToken)?)
    } else {
        None
    };
    let provider = identity_provider_from_config(config, api_keys, clock, audit);
    Ok((provider, dev_token))
}
