// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The worker side of the terminal bridge.
//!
//! * [`negotiate_from_hello`] and friends — the protocol-version handshake.
//! * [`HijackCoordinator`] — the single-writer hijack lease of one session.
//! * [`Hijackable`] — pause, step and watchdog primitives for a worker's
//!   automation loop.
//! * [`TermBridge`] — the WebSocket client that connects a [`Worker`] to the
//!   hub over the inline DLE/STX control channel.
//!
//! The hub is untrusted from here: inbound messages are bounded, malformed
//! input ends the connection or is ignored, and nothing it sends can panic the
//! worker.

pub(crate) mod coerce;
mod config;
mod contracts;
mod coordinator;
mod hijackable;
mod link;
mod observer;
mod worker_link;

#[cfg(test)]
mod tests;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use config::{
    BridgeConfig, BridgeError, InputMode, MessageHandler, Session, TermEncoding, Watch, Worker,
};
pub use contracts::{
    negotiate, negotiate_from_hello, negotiate_protocol_version, parse_client_range,
    ProtocolMismatchError, CURRENT_PROTOCOL_VERSION, MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION,
    PREFERRED_PROTOCOL_VERSION, WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON,
};
pub use coordinator::{Grant, HijackCoordinator, HijackSession, LeaseError, Refusal};
pub use hijackable::{Hijackable, StuckCallback, WatchdogOptions, DEFAULT_STEP_CHECKPOINTS};
pub use link::LinkError;
pub use observer::Observer;
pub use worker_link::TermBridge;

pub use futures_util::future::BoxFuture;

/// An error of a caller's own [`Worker`], [`Session`] or [`Observer`].
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Locks `mutex`; every critical section here leaves its data valid, so a
/// panic elsewhere does not poison it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
