// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What can go wrong in an embedded session.

use std::time::Duration;

/// The error of code this module calls but did not write.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Why an embed operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EmbedError {
    /// A caller-supplied value is out of range or malformed.
    #[error("invalid {name}: {reason}")]
    InvalidOption {
        /// The option.
        name: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// The hub already has a session of that id.
    #[error("session already exists: {0}")]
    SessionExists(String),
    /// The session already has a client of that id.
    #[error("client already attached: {0}")]
    ClientExists(String),
    /// A bound on the number of things kept was reached.
    #[error("too many {what} (limit {limit})")]
    LimitReached {
        /// What there are too many of.
        what: &'static str,
        /// The bound.
        limit: usize,
    },
    /// A unit of bytes is larger than the session takes.
    #[error("payload of {size} bytes is over the limit of {limit}")]
    PayloadTooLarge {
        /// Its size.
        size: usize,
        /// The bound.
        limit: usize,
    },
    /// The session is shut down.
    #[error("session closed")]
    Closed,
    /// The client is detached and everything queued for it has been read.
    #[error("client closed")]
    ClientClosed,
    /// The upstream is live; use
    /// [`replace_upstream`](super::Session::replace_upstream).
    #[error("upstream already connected")]
    AlreadyConnected,
    /// There is no live upstream.
    #[error("upstream not connected")]
    NotConnected,
    /// An interceptor called the session it is running in, which would wait
    /// for itself. It has
    /// [`InterceptContext::send_to_upstream`](super::InterceptContext::send_to_upstream).
    #[error("session called from its own interceptor")]
    Reentrant,
    /// Injections or sends from inside the interceptor are nested too deeply.
    #[error("interceptor nested deeper than {limit}")]
    TooDeep {
        /// The bound.
        limit: usize,
    },
    /// The upstream failed.
    #[error("upstream {operation} failed")]
    Upstream {
        /// What it was asked to do.
        operation: &'static str,
        /// Its error.
        #[source]
        source: BoxError,
    },
    /// The upstream took too long.
    #[error("upstream {operation} timed out after {timeout:?}")]
    UpstreamTimeout {
        /// What it was asked to do.
        operation: &'static str,
        /// The deadline that passed.
        timeout: Duration,
    },
    /// The interceptor failed; the unit it was given is dropped.
    #[error("interceptor failed")]
    Interceptor(#[source] BoxError),
}
