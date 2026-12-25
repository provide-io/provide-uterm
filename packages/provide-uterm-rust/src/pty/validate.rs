// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Checks run before any system call sees the value. Reference `_validate.py`
//! and `socket_utils.py`; the messages are the reference's.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::pycompat::str_repr;

/// Longest command path, in characters.
pub const MAX_PATH_LEN: usize = 4096;
/// Longest OS username, in characters.
pub const MAX_USERNAME_LEN: usize = 255;
/// Longest PAM service name, in characters.
pub const MAX_SERVICE_LEN: usize = 255;
/// Most variables a caller may add to the child's environment.
pub const MAX_ENV_KEYS: usize = 1000;
/// Longest environment value, in characters.
pub const MAX_ENV_VALUE_LEN: usize = 65536;
/// Most arguments a command may be given.
pub const MAX_ARGS: usize = 4096;
/// Longest single argument, in bytes: Linux's `MAX_ARG_STRLEN`.
pub const MAX_ARG_LEN: usize = 131_072;

/// A value that must not reach a system call.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ValidationError {
    /// The value is empty.
    #[error("{0} must not be empty")]
    Empty(&'static str),
    /// The value holds a NUL, where C would stop reading.
    #[error("{0} contains null byte")]
    NullByte(String),
    /// The value is over its limit.
    #[error("{what} too long (max {max} chars)")]
    TooLong {
        /// Which value.
        what: String,
        /// Its limit.
        max: usize,
    },
    /// The command would be looked up rather than run.
    #[error("command must be an absolute path (got {}); relative paths and shell lookups are not allowed", str_repr(.0))]
    RelativeCommand(String),
    /// The name holds a character outside its alphabet.
    #[error("{what} {} contains invalid character; only {allowed} are allowed", str_repr(.value))]
    InvalidCharacter {
        /// Which name.
        what: &'static str,
        /// The name.
        value: String,
        /// The alphabet.
        allowed: &'static str,
    },
    /// Too many environment variables.
    #[error("env dict has too many keys (max {MAX_ENV_KEYS})")]
    TooManyEnvKeys,
    /// A key that would smuggle in a second variable.
    #[error("invalid key {}: env keys must not contain '='", str_repr(.0))]
    EnvKeyHasEquals(String),
    /// Too many command arguments.
    #[error("too many command arguments (max {MAX_ARGS})")]
    TooManyArgs,
    /// The socket path is relative.
    #[error("socket path must be an absolute path")]
    RelativeSocketPath,
}

/// Emptiness, NUL and length: the checks every name shares.
fn check_text(what: &'static str, value: &str, max: usize) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::Empty(what));
    }
    if value.contains('\0') {
        return Err(ValidationError::NullByte(what.into()));
    }
    if value.chars().count() > max {
        let what = if what == "command" {
            "command path"
        } else {
            what
        };
        return Err(ValidationError::TooLong {
            what: what.into(),
            max,
        });
    }
    Ok(())
}

/// Checks a command for `execve`: an absolute path, never a `PATH` lookup.
///
/// # Errors
///
/// When the command is empty, relative, too long or holds a NUL.
pub fn validate_command(command: &str) -> Result<(), ValidationError> {
    check_text("command", command, MAX_PATH_LEN)?;
    if !command.starts_with('/') {
        return Err(ValidationError::RelativeCommand(command.into()));
    }
    Ok(())
}

/// Checks the arguments that follow the command.
///
/// # Errors
///
/// When there are too many, or one is too long or holds a NUL.
pub fn validate_args(args: &[String]) -> Result<(), ValidationError> {
    if args.len() > MAX_ARGS {
        return Err(ValidationError::TooManyArgs);
    }
    for arg in args {
        if arg.contains('\0') {
            return Err(ValidationError::NullByte("command argument".into()));
        }
        if arg.len() >= MAX_ARG_LEN {
            return Err(ValidationError::TooLong {
                what: "command argument".into(),
                max: MAX_ARG_LEN - 1,
            });
        }
    }
    Ok(())
}

/// Checks an OS username.
///
/// # Errors
///
/// When it is empty, too long, or holds anything but `[A-Za-z0-9._-]`.
pub fn validate_username(username: &str) -> Result<(), ValidationError> {
    check_text("username", username, MAX_USERNAME_LEN)?;
    if !username
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(ValidationError::InvalidCharacter {
            what: "username",
            value: username.into(),
            allowed: "A-Z, a-z, 0-9, '.', '_', '-'",
        });
    }
    Ok(())
}

/// Checks a PAM service name, which PAM reads as a file name.
///
/// # Errors
///
/// When it is empty, too long, or holds anything but `[A-Za-z0-9_-]`.
pub fn validate_service_name(service: &str) -> Result<(), ValidationError> {
    check_text("PAM service name", service, MAX_SERVICE_LEN)?;
    if !service
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(ValidationError::InvalidCharacter {
            what: "PAM service name",
            value: service.into(),
            allowed: "A-Z, a-z, 0-9, '_', '-'",
        });
    }
    Ok(())
}

/// Checks variables bound for the child's environment.
///
/// # Errors
///
/// When there are too many, a key holds `=`, either half holds a NUL, or a
/// value is too long.
pub fn validate_env(env: &BTreeMap<String, String>) -> Result<(), ValidationError> {
    if env.len() > MAX_ENV_KEYS {
        return Err(ValidationError::TooManyEnvKeys);
    }
    for (key, value) in env {
        if key.contains('=') {
            return Err(ValidationError::EnvKeyHasEquals(key.clone()));
        }
        if key.contains('\0') {
            return Err(ValidationError::NullByte(format!(
                "env key {}",
                str_repr(key)
            )));
        }
        let what = || format!("env value for {}", str_repr(key));
        if value.contains('\0') {
            return Err(ValidationError::NullByte(what()));
        }
        if value.chars().count() > MAX_ENV_VALUE_LEN {
            return Err(ValidationError::TooLong {
                what: what(),
                max: MAX_ENV_VALUE_LEN,
            });
        }
    }
    Ok(())
}

/// Checks a Unix socket path. A leading NUL (Linux's abstract namespace,
/// which has no file permissions) is refused with every other.
///
/// # Errors
///
/// When it is relative or holds a NUL.
pub fn validate_socket_path(path: &str) -> Result<(), ValidationError> {
    if path.contains('\0') {
        return Err(ValidationError::NullByte("socket path".into()));
    }
    if !path.starts_with('/') {
        return Err(ValidationError::RelativeSocketPath);
    }
    Ok(())
}
