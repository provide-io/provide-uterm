// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bootstrap configuration.

use std::fmt;
use std::str::FromStr;

use super::ControlPlaneError;
use crate::pycompat::display_url;

/// The URL of a database that lives only in memory.
pub(super) const MEMORY_URL: &str = ":memory:";

/// A control-plane storage engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// The volatile in-memory backend.
    #[default]
    Memory,
    /// The durable `SQLite`-file backend.
    Sqlite,
}

impl Backend {
    /// The configuration spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Sqlite => "sqlite",
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Backend {
    type Err = ControlPlaneError;

    /// Parses a configured backend name; the empty string is the default.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "" | "memory" => Ok(Self::Memory),
            "sqlite" => Ok(Self::Sqlite),
            other => Err(ControlPlaneError::Configuration(format!(
                "unsupported control-plane backend: {other}"
            ))),
        }
    }
}

/// Engine feature flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineCapabilities {
    /// Writes are transactional.
    pub supports_transactions: bool,
    /// The schema is versioned and migrated.
    pub supports_migrations: bool,
    /// A failed transaction may be retried.
    pub supports_retries: bool,
}

impl Default for EngineCapabilities {
    fn default() -> Self {
        Self {
            supports_transactions: true,
            supports_migrations: true,
            supports_retries: true,
        }
    }
}

/// Bootstrap configuration for a control-plane backend.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    /// Which engine to build.
    pub backend: Backend,
    /// A filesystem path, a `sqlite:///path` URL, or `:memory:`.
    pub database_url: String,
    /// The advertised feature flags.
    pub capabilities: EngineCapabilities,
}

/// The URL of another kind of database, which is refused, may hold a password.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("backend", &self.backend)
            .field("database_url", &display_url(&self.database_url))
            .field("capabilities", &self.capabilities)
            .finish()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backend: Backend::default(),
            database_url: MEMORY_URL.to_owned(),
            capabilities: EngineCapabilities::default(),
        }
    }
}

impl Config {
    /// A `SQLite` configuration for `database_url`.
    #[must_use]
    pub fn sqlite(database_url: impl Into<String>) -> Self {
        Self {
            backend: Backend::Sqlite,
            database_url: database_url.into(),
            ..Self::default()
        }
    }

    /// The configuration with an empty URL replaced by `:memory:`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.database_url.is_empty() {
            MEMORY_URL.clone_into(&mut self.database_url);
        }
        self
    }
}
