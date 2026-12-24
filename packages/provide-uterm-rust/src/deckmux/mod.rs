// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `DeckMux` collaborative presence (Go `deckmux`, Python `provide.uterm.deckmux`).
//!
//! `DeckMux` tracks the ephemeral, per-session presence of every browser watching
//! a shared terminal, arbitrates which participant holds the input "control"
//! lease, buffers non-owner keystrokes, and derives deterministic display names
//! and colors. It emits four wire messages: `presence_update`,
//! `presence_sync`, `presence_leave` and `control_transfer`.
//!
//! Every exported type is safe for concurrent use.

mod canonical;
mod edge;
mod identity;
mod names;
mod presence;
mod protocol;
mod service;
mod transfer;

#[cfg(test)]
mod tests;

pub use edge::{line_to_edge_position, scroll_center_line, viewport_to_edge_range};
pub use identity::{
    identity_as_principal, parse_identity_frame, presence_from_identity, IdentityPrincipal,
    ResolvedIdentity, MAX_CLAIMS_BYTES,
};
pub use names::{generate_color, generate_initials, generate_name};
pub use presence::{PresenceStore, UserPresence};
pub use protocol::{
    encode_keys_display, make_control_transfer, make_presence_leave, make_presence_sync,
    make_presence_update, Message, QueueMode, TransferReason, MSG_AUTO_TRANSFER_WARNING,
    MSG_CONTROL_REQUEST, MSG_CONTROL_TRANSFER, MSG_PRESENCE_LEAVE, MSG_PRESENCE_SYNC,
    MSG_PRESENCE_UPDATE, MSG_QUEUED_INPUT,
};
pub use service::{AnonConn, Broadcaster, Conn, DeckMuxPresence, Principal};
pub use transfer::{TransferManager, MAX_QUEUED_USERS, MAX_QUEUE_LENGTH};

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Errors raised by `DeckMux` operations.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DeckMuxError {
    /// A presence update named a field that does not exist.
    #[error("unknown presence field: {0}")]
    UnknownField(String),
    /// A browser-supplied `selection` or `pin` value was rejected.
    #[error("invalid presence {field}: {reason}")]
    InvalidPresence {
        /// The offending field.
        field: String,
        /// Why it was rejected.
        reason: String,
    },
    /// A keystroke queue mode other than `display` or `replay`.
    #[error("unknown keystroke queue mode: {0}")]
    UnknownQueueMode(String),
    /// An idle threshold that is not a finite number.
    #[error("auto-transfer idle threshold must be finite")]
    InvalidIdleThreshold,
    /// The host hub failed to deliver a message.
    #[error("broadcast failed: {0}")]
    Broadcast(String),
}

/// Lock a mutex, recovering the data if another holder panicked. Every critical
/// section here leaves the data consistent, so poisoning carries no meaning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Python `str.isspace`: Unicode whitespace plus the information separators.
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}
