// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Builds the engine a [`Config`] asks for.
//!
//! An unknown backend name is refused earlier, by
//! [`Backend::from_str`](std::str::FromStr::from_str).

use std::sync::Arc;

use super::{memory, sqlite, Backend, Config, Engine};

/// Constructs the configured engine. Nothing is opened yet.
#[must_use]
pub fn new(config: Config) -> Arc<dyn Engine> {
    match config.backend {
        Backend::Memory => Arc::new(memory::MemoryEngine::new(config)),
        Backend::Sqlite => Arc::new(sqlite::SqliteEngine::new(config)),
    }
}
