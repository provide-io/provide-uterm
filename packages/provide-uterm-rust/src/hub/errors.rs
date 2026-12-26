// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Typed failures of the hub (Go `hub/errors.go` and the error types spread
//! over its services).

use crate::bridge::{WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON};
use crate::pycompat::str_repr;

/// A role name that is not viewer, operator or admin.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid role: {}", str_repr(.0))]
pub struct InvalidRole(pub String);

/// An input mode that is not hijack or open.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid input mode: {}", str_repr(.0))]
pub struct InvalidInputModeError(pub String);

/// The worker is not registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("worker not found: {}", str_repr(.0))]
pub struct WorkerNotFound(pub String);

/// The connection must be closed with this code and reason.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("websocket rejected (code={code}): {reason}")]
pub struct WebSocketRejection {
    /// WebSocket close code.
    pub code: u16,
    /// Close reason.
    pub reason: String,
}

impl WebSocketRejection {
    /// A later connection of the worker stands.
    #[must_use]
    pub fn replaced() -> Self {
        Self {
            code: WORKER_REPLACED_CLOSE_CODE,
            reason: WORKER_REPLACED_REASON.to_owned(),
        }
    }

    /// A policy violation (1008).
    #[must_use]
    pub fn policy(reason: &str) -> Self {
        Self {
            code: 1008,
            reason: reason.to_owned(),
        }
    }
}

/// A gate, identity provider or telemetry sink failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("policy gate failed: {0}")]
pub struct PolicyGateError(pub String);

/// A resume-token store failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("resume store failed: {0}")]
pub struct ResumeStoreError(pub String);

/// Why a role resolver refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RoleResolveError {
    /// Close the connection with this code; passed on unchanged.
    #[error(transparent)]
    Rejected(#[from] WebSocketRejection),
    /// Anything else.
    #[error("{0}")]
    Failed(String),
}

/// A prompt guard regex was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct PromptRegexError {
    /// Text for the client.
    pub message: String,
    /// What is wrong with it.
    pub kind: PromptRegexErrorKind,
}

/// See [`PromptRegexError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptRegexErrorKind {
    /// Over the length limit.
    TooLong,
    /// A shape that backtracks catastrophically in Python.
    Unsafe,
    /// Does not compile.
    Invalid,
}

impl PromptRegexErrorKind {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLong => "too_long",
            Self::Unsafe => "unsafe",
            Self::Invalid => "invalid",
        }
    }
}

/// What somebody who holds a tunnel is told when they step it.
pub const TUNNEL_STEPPED: &str = "a tunnel cannot be stepped";

/// Why a hijack was not granted. The text is the wire's error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HijackDenied {
    /// No worker is connected, or it died taking the pause.
    #[error("no_worker")]
    NoWorker,
    /// Somebody holds the session or is about to.
    #[error("already_hijacked")]
    AlreadyHijacked,
    /// The session is in open input mode.
    #[error("open_mode")]
    OpenMode,
    /// The browser is gone, or another transition held the session for too long.
    #[error("cancelled")]
    Cancelled,
    /// The hijack id is empty or too long to be one.
    #[error("invalid_hijack_id")]
    InvalidHijackId,
}

/// Why owned input was not delivered. The text is the wire's error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OwnedInputDenied {
    /// The REST hijack does not exist or has expired.
    #[error("invalid_hijack")]
    InvalidHijack,
    /// The browser may not type, or no longer holds what it held.
    #[error("not_owner")]
    NotOwner,
    /// No worker is connected.
    #[error("no_worker")]
    NoWorker,
    /// The worker's socket failed.
    #[error("send_failed")]
    SendFailed,
    /// A tunnel worker cannot take this message.
    #[error("unsupported")]
    Unsupported,
    /// Another transition held the session for too long.
    #[error("cancelled")]
    Cancelled,
}

/// Why the input mode was not changed. The text is the wire's error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InputModeDenied {
    /// The worker is not registered.
    #[error("not_found")]
    NotFound,
    /// A hijacked session cannot be opened.
    #[error("active_hijack")]
    ActiveHijack,
    /// Another transition held the session for too long.
    #[error("cancelled")]
    Cancelled,
}

/// A hub operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HubError {
    /// Another transition held the session for too long.
    #[error("hub operation timed out")]
    Timeout,
    /// The operation's task died.
    #[error("hub operation failed")]
    Interrupted,
    /// The connection must be closed.
    #[error(transparent)]
    Rejected(#[from] WebSocketRejection),
    /// The browser's role could not be resolved; reject the connection.
    #[error("browser role resolution failed for worker {}", str_repr(.0))]
    BrowserRoleResolution(String),
    /// A gate or identity provider failed.
    #[error(transparent)]
    Policy(#[from] PolicyGateError),
    /// The resume-token store failed.
    #[error(transparent)]
    ResumeStore(#[from] ResumeStoreError),
    /// The submitting browser may no longer type.
    #[error("approval input ownership is no longer valid")]
    ApprovalOwnershipInvalid,
    /// The approval request id is taken.
    #[error("approval request id already exists")]
    ApprovalDuplicateId,
    /// The approval store is at its cap.
    #[error("too many approval requests")]
    ApprovalCapacity,
}
