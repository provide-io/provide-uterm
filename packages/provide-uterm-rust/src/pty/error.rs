// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io;

use thiserror::Error;

use super::{ConfigError, PamError, UidMapError, ValidationError};

/// Match the reference's strerror text without Rust's numeric suffix.
fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    text.split_once(" (os error ")
        .map_or(text.as_str(), |(reason, _)| reason)
        .to_lowercase()
}

/// Why a connector, socket or listener refused or failed.
#[derive(Debug, Error)]
pub enum PtyError {
    /// A parameter failed validation.
    #[error(transparent)]
    Validation(#[from] ValidationError),
    /// The connector configuration is unusable.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The user to run as could not be resolved, or may not be used.
    #[error(transparent)]
    UidMap(#[from] UidMapError),
    /// PAM refused, or is not available.
    #[error(transparent)]
    Pam(#[from] PamError),
    /// A PAM login was asked for by a server that is not root.
    #[error("user-switching via PAM requires the server to run as root")]
    RootRequired,
    /// `start` was called on something already running.
    #[error("{0} already started")]
    AlreadyStarted(&'static str),
    /// The child could not be given the requested identity. Nothing was run.
    #[error("cannot drop privileges: {0}")]
    PrivilegeDrop(#[source] io::Error),
    /// The operating system could not start the requested executable.
    #[error("cannot run {command}: {}", reason(.source))]
    Spawn {
        /// Executable path, without its arguments or environment.
        command: String,
        /// The failure.
        source: io::Error,
    },
    /// An operating-system call failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: &'static str,
        /// The failure.
        source: io::Error,
    },
}

impl PtyError {
    /// Whether what was asked for is wrong, and not what became of it. A
    /// program that cannot be run counts: in the reference it is started and
    /// ends at once, and one that has ended is not run again.
    pub(crate) fn is_misconfigured(&self) -> bool {
        match self {
            Self::Validation(_)
            | Self::Config(_)
            | Self::UidMap(_)
            | Self::PrivilegeDrop(_)
            | Self::Pam(PamError::Validation(_)) => true,
            // Unless the machine only has no room for it now.
            Self::Spawn { source, .. } => !matches!(
                source.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::OutOfMemory
            ),
            _ => false,
        }
    }
}

#[cfg(unix)]
impl PtyError {
    pub(super) fn io(context: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Io { context, source }
    }
}
