// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! From a document or a file to a config.

use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use super::error::ConfigError;
use super::root::UtermServerConfig;
use super::session::ConnectorTypes;
use super::value::{table_from_toml, ConfigValue, Table};

/// The largest config file read. A config with ten thousand sessions is a
/// tenth of this.
pub const MAX_CONFIG_BYTES: u64 = 16 * 1024 * 1024;

const TABLE_SECTIONS: [&str; 10] = [
    "server",
    "auth",
    "ui",
    "recording",
    "profiles",
    "security",
    "tunnel",
    "webhooks",
    "pam",
    "control_plane",
];

/// What the caller knows and a document does not say.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct LoadOptions {
    /// The connector types plug-ins have registered.
    pub connector_types: ConnectorTypes,
}

/// `over` on top of `base`: tables merge, anything else replaces.
pub(super) fn deep_merge(base: &Table, over: &Table) -> Table {
    let mut merged = base.clone();
    for (key, value) in over {
        let value = match (merged.get(key), value) {
            (Some(ConfigValue::Table(base)), ConfigValue::Table(over)) => {
                ConfigValue::Table(deep_merge(base, over))
            }
            _ => value.clone(),
        };
        merged.insert(key.clone(), value);
    }
    merged
}

/// Merges a document over the defaults and validates the result.
///
/// The defaults include the public URL derived from the default bind, so a
/// document that moves the port and names no `public_base_url` keeps the
/// default one, as in the reference.
///
/// # Errors
///
/// [`ConfigError::NotATable`] or [`ConfigError::Invalid`].
pub fn config_from_mapping(
    data: &Table,
    options: &LoadOptions,
) -> Result<UtermServerConfig, ConfigError> {
    let mut data = data.clone();
    for section in TABLE_SECTIONS {
        match data.get(section) {
            None | Some(ConfigValue::Table(_)) => {}
            Some(other) => {
                let got = other.type_name();
                return Err(ConfigError::NotATable { section, got });
            }
        }
    }
    if let Some(ConfigValue::List(sessions)) = data.get_mut("sessions") {
        sessions.retain(|entry| entry.as_table().is_some());
    }
    let server = data.get("server").and_then(ConfigValue::as_table);
    let url = server.and_then(|server| server.get("public_base_url"));
    let names_address = matches!(url, Some(ConfigValue::Str(url)) if !url.is_empty());
    let defaults = UtermServerConfig::default().to_value();
    let merged = match &defaults {
        ConfigValue::Table(defaults) => deep_merge(defaults, &data),
        _ => data,
    };
    let config =
        UtermServerConfig::read_with(&ConfigValue::Table(merged), &options.connector_types);
    let mut config = config.map_err(ConfigError::Invalid)?;
    if !names_address {
        // It came from the defaults, which have one of their own.
        let url = config.server.public_base_url.clone();
        config.server.assume_public_base_url(url);
    }
    Ok(config)
}

/// Reads a TOML document.
///
/// # Errors
///
/// [`ConfigError::Syntax`], and those of [`config_from_mapping`].
pub fn config_from_toml(
    text: &str,
    options: &LoadOptions,
) -> Result<UtermServerConfig, ConfigError> {
    let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
        let line = error.span().and_then(|span| text.get(..span.start));
        ConfigError::Syntax {
            line: line.map(|before| before.matches('\n').count() + 1),
            message: error.message().to_owned(),
        }
    })?;
    config_from_mapping(&table_from_toml(table), options)
}

/// Reads a config file, or gives the defaults without one. A relative
/// `recording.directory` is resolved against the file's directory.
///
/// # Errors
///
/// [`ConfigError::Read`], [`ConfigError::TooLarge`], and those of
/// [`config_from_toml`].
pub fn load_server_config(
    path: Option<&Path>,
    options: &LoadOptions,
) -> Result<UtermServerConfig, ConfigError> {
    let Some(path) = path else {
        return Ok(UtermServerConfig::default());
    };
    let unreadable = |source| ConfigError::Read {
        path: path.to_owned(),
        source,
    };
    let mut text = String::new();
    let file = File::open(path).map_err(unreadable)?;
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(unreadable)?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ConfigError::TooLarge {
            path: path.to_owned(),
            max: MAX_CONFIG_BYTES,
        });
    }
    let mut config = config_from_toml(&text, options)?;
    if !config.recording.directory.is_absolute() {
        let parent = path.parent().unwrap_or(Path::new(""));
        let joined = std::path::absolute(parent.join(&config.recording.directory));
        config.recording.directory = resolve(&joined.map_err(unreadable)?);
    }
    Ok(config)
}

/// `Path.resolve()` of an absolute path: links are followed, and what does
/// not exist is taken as it is spelled.
fn resolve(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => {
                resolved.push(other);
                if let Ok(real) = resolved.canonicalize() {
                    resolved = real;
                }
            }
        }
    }
    resolved
}
