// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The spawn sandbox: worker configs are only taken from one directory.

use std::path::{Component, Path, PathBuf};

use super::config::Environment;

/// Names the directory worker configs must live under, when
/// `spawn_config_dir` does not.
pub const CONFIG_DIR_ENV_VAR: &str = "UTERM_CONFIG_DIR";

/// Longest agent id accepted; ids name log files.
pub(super) const MAX_AGENT_ID_LEN: usize = 128;

/// Whether `id` is `[A-Za-z0-9_][A-Za-z0-9_-]*` and short enough to name a
/// file. A worker is given its id as an argument, where one that starts with
/// `-` would be read as an option.
pub(super) fn is_valid_agent_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id.len() <= MAX_AGENT_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// A config path the sandbox refuses. `Display` holds the full detail, with
/// the sandbox's location, for logs; [`Self::public_message`] is what an HTTP
/// caller is told.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigPathRejected {
    /// No sandbox directory is configured.
    #[error("config dir is not configured; refusing to spawn from an unrestricted path")]
    NotConfigured,
    /// The file is not YAML.
    #[error("config_path must be a .yaml or .yml file: {0}")]
    NotYaml(String),
    /// The path resolves outside the sandbox, or cannot be resolved.
    #[error("config_path is outside config dir ({base}): {path}")]
    Outside {
        /// The resolved sandbox directory.
        base: String,
        /// The path as given.
        path: String,
    },
}

impl ConfigPathRejected {
    /// The rule broken, without paths.
    #[must_use]
    pub fn public_message(&self) -> &'static str {
        match self {
            Self::NotConfigured => {
                "config dir is not configured; refusing to spawn from an unrestricted path"
            }
            Self::NotYaml(_) => "config_path must be a .yaml or .yml file",
            Self::Outside { .. } => "config_path is outside the spawn config dir",
        }
    }
}

/// Resolves `path` to an absolute path with every symlink followed. The part
/// that does not exist is kept as spelled, with `..` applied. A dangling
/// symlink, or a relative path with no working directory, does not resolve.
pub(super) fn realpath(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut missing = Vec::new();
    let mut existing = absolute.as_path();
    let resolved = loop {
        if let Ok(resolved) = existing.canonicalize() {
            break resolved;
        }
        if existing.symlink_metadata().is_ok() {
            return None;
        }
        missing.push(existing.components().next_back()?);
        existing = existing.parent()?;
    };
    Some(
        missing
            .into_iter()
            .rev()
            .fold(resolved, |mut acc, component| {
                if component == Component::ParentDir {
                    acc.pop();
                } else {
                    acc.push(component);
                }
                acc
            }),
    )
}

/// Checks that `config_path` is a YAML file inside the sandbox, following
/// symlinks on both sides, and returns where it really is.
///
/// The sandbox is `config_dir`, else [`CONFIG_DIR_ENV_VAR`]; with neither,
/// every path is refused.
///
/// # Errors
///
/// [`ConfigPathRejected`] naming the rule broken.
pub fn validate_config_path(
    config_path: &str,
    config_dir: &str,
    environment: &Environment,
) -> Result<String, ConfigPathRejected> {
    let base = match config_dir {
        "" => environment.get(CONFIG_DIR_ENV_VAR),
        dir => dir.to_owned(),
    };
    if base.is_empty() {
        return Err(ConfigPathRejected::NotConfigured);
    }
    let resolved = realpath(Path::new(config_path));
    let is_yaml = resolved
        .as_deref()
        .unwrap_or(Path::new(config_path))
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
    if !is_yaml {
        return Err(ConfigPathRejected::NotYaml(config_path.to_owned()));
    }
    let root = realpath(Path::new(&base));
    let inside = root.as_deref().and_then(|root| {
        // Workers take the path as an argument, so it must be Unicode.
        let resolved = resolved.filter(|path| path.starts_with(root))?;
        resolved.into_os_string().into_string().ok()
    });
    match inside {
        Some(resolved) => Ok(resolved),
        None => Err(ConfigPathRejected::Outside {
            base: root.map_or(base, |r| r.display().to_string()),
            path: config_path.to_owned(),
        }),
    }
}
