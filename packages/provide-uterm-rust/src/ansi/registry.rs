// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The color dialect registry and `normalize_colors`.

use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use super::dialects::{
    handle_brace_tokens, handle_extended_tokens, handle_pipe_codes, handle_tilde_codes,
};

type Handler = Arc<dyn Fn(&str) -> String + Send + Sync>;
type Builtin = (&'static str, fn(&str) -> String);

/// Errors from registering or removing a dialect.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DialectError {
    /// The name is already taken.
    #[error("color dialect {0:?} is already registered")]
    AlreadyRegistered(String),
    /// No dialect has this name.
    #[error("color dialect {0:?} is not registered")]
    NotRegistered(String),
}

/// Built-ins are registered in the Python implementation's order.
static REGISTRY: LazyLock<RwLock<Vec<(String, Handler)>>> = LazyLock::new(|| {
    let builtins: [Builtin; 4] = [
        ("brace_tokens", handle_brace_tokens),
        ("extended_tokens", handle_extended_tokens),
        ("tilde_codes", handle_tilde_codes),
        ("pipe_codes", handle_pipe_codes),
    ];
    RwLock::new(
        builtins
            .into_iter()
            .map(|(name, f)| (name.to_owned(), Arc::new(f) as Handler))
            .collect(),
    )
});

/// Registers a color token dialect. Handlers run in registration order.
pub fn register_color_dialect(
    name: &str,
    handler: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Result<(), DialectError> {
    let mut registry = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    if registry.iter().any(|(n, _)| n == name) {
        return Err(DialectError::AlreadyRegistered(name.to_owned()));
    }
    registry.push((name.to_owned(), Arc::new(handler)));
    Ok(())
}

/// Removes a previously registered dialect.
pub fn unregister_color_dialect(name: &str) -> Result<(), DialectError> {
    let mut registry = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    let index = registry
        .iter()
        .position(|(n, _)| n == name)
        .ok_or_else(|| DialectError::NotRegistered(name.to_owned()))?;
    registry.remove(index);
    Ok(())
}

/// The names of all registered dialects, in call order.
pub fn registered_dialects() -> Vec<String> {
    let registry = REGISTRY.read().unwrap_or_else(PoisonError::into_inner);
    registry.iter().map(|(n, _)| n.clone()).collect()
}

/// Converts all registered BBS color token formats to ANSI escapes.
pub fn normalize_colors(text: &str) -> String {
    // Handlers run outside the lock, so one may itself use the registry.
    let handlers: Vec<Handler> = {
        let registry = REGISTRY.read().unwrap_or_else(PoisonError::into_inner);
        registry.iter().map(|(_, h)| Arc::clone(h)).collect()
    };
    handlers.iter().fold(text.to_owned(), |text, h| h(&text))
}

/// Alias for [`normalize_colors`].
pub fn preview_ansi(text: &str) -> String {
    normalize_colors(text)
}

#[cfg(test)]
mod tests;
