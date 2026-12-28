// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `[[auth.gateways]]`: the SSH gateways that people may log in through
//! (`docs/decisions/ard-ssh-gateway-login.md`).
//!
//! What they need of the rest of the configuration is checked at startup, by
//! the server.

use super::error::{ConfigError, ErrorDetail};
use super::field::{Field, Read, Reader};
use super::session::ConnectorTypes;
use super::value::{ConfigValue, Table};
use crate::pycompat::str_repr;
use crate::serverauth::gateway_pass::{is_gateway_id, GatewayKey};

/// The longest an SSH key may go on while its owner does not sign in, in days.
pub(super) const MAX_KEY_MAX_IDLE_DAYS: i64 = 365;

/// One gateway: its name, and the key that proves a pass to be its own.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayConfig {
    /// Its name: 1 to 63 of `a-z`, `0-9` and `-`.
    pub id: String,
    /// Its public key in PEM, as `uterm gateway init` prints it.
    pub public_key: String,
    /// Whether an admin who comes through it is one there too.
    pub allow_admin: bool,
}

impl GatewayConfig {
    /// Reads and checks one table.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Invalid`] with every refusal.
    pub fn from_value(value: &ConfigValue) -> Result<Self, ConfigError> {
        Self::read(value, &ConnectorTypes::default()).map_err(ConfigError::Invalid)
    }

    /// Every setting as a document.
    #[must_use]
    pub fn to_value(&self) -> ConfigValue {
        self.dump()
    }
}

impl Field for GatewayConfig {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        let mut reader = Reader::new(value, "GatewayConfig", known)?;
        let id = reader.required("id", Ok);
        let public_key = reader.required("public_key", Ok);
        let allow_admin = reader.field("allow_admin", bool::default, Ok);
        let errors = reader.finish();
        let (Some(id), Some(public_key), Some(allow_admin), true) =
            (id, public_key, allow_admin, errors.is_empty())
        else {
            return Err(errors);
        };
        let gateway = Self {
            id,
            public_key,
            allow_admin,
        };
        key_of(&gateway).map_err(|error| vec![error])?;
        Ok(gateway)
    }

    fn dump(&self) -> ConfigValue {
        let mut table = Table::new();
        table.insert("id".to_owned(), self.id.dump());
        table.insert("public_key".to_owned(), self.public_key.dump());
        table.insert("allow_admin".to_owned(), self.allow_admin.dump());
        ConfigValue::Table(table)
    }
}

/// The key of a gateway whose name and key can be used. No refusal quotes the
/// key.
fn key_of(gateway: &GatewayConfig) -> Result<GatewayKey, ErrorDetail> {
    let id = &gateway.id;
    if !is_gateway_id(id) {
        let shown: String = id.chars().take(80).collect();
        return Err(ErrorDetail::value(format!(
            "auth.gateways: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; got: {}",
            str_repr(&shown)
        )));
    }
    GatewayKey::from_pem(&gateway.public_key).map_err(|error| {
        ErrorDetail::value(format!(
            "auth.gateways: public_key of {} {error}",
            str_repr(id)
        ))
    })
}

/// Refuses two gateways with one name, or with one key: a pass would not say
/// which made it.
pub(super) fn check_gateways(gateways: &[GatewayConfig]) -> Result<(), ErrorDetail> {
    let mut seen: Vec<(&str, GatewayKey)> = Vec::new();
    for gateway in gateways {
        let id = gateway.id.as_str();
        if seen.iter().any(|(other, _)| *other == id) {
            return Err(ErrorDetail::value(format!(
                "auth.gateways: the id {} is there twice",
                str_repr(id)
            )));
        }
        let key = key_of(gateway)?;
        if let Some((other, _)) = seen.iter().find(|(_, other)| *other == key) {
            return Err(ErrorDetail::value(format!(
                "auth.gateways: {} and {} have the same public_key",
                str_repr(other),
                str_repr(id)
            )));
        }
        seen.push((id, key));
    }
    Ok(())
}
