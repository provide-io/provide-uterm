// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Host-embeddable terminal sessions, in process: an upstream, any number of
//! clients, and an interceptor that sees every unit of bytes between them.
//!
//! A [`Hub`] creates [`Session`]s. A session reads its [`UpstreamPipe`], passes
//! each unit through the [`ByteInterceptor`], and fans the result out to the
//! attached clients, each with its own bounded queue; what clients send takes
//! the same way back. Units are handled one at a time, in order.
//!
//! [`ConnectionTransportUpstream`] makes a pipe of any
//! [`ConnectionTransport`](crate::transports::ConnectionTransport);
//! [`MemoryUpstream`] and [`ScriptedTelnetUpstream`] are pipes without a
//! network, driven by the host.

mod client;
mod error;
mod hub;
mod memory;
mod pipeline;
mod session;
mod telnet_upstream;
mod types;

pub use client::ClientHandle;
pub use error::{BoxError, EmbedError};
pub use hub::{Hub, SessionOptions, MAX_SESSIONS};
pub use memory::MemoryUpstream;
pub use pipeline::{ByteInterceptor, InterceptContext, PassThrough, MAX_PIPELINE_DEPTH};
pub use session::{Session, SessionLimits};
pub use telnet_upstream::{ConnectionTransportUpstream, ScriptedTelnetUpstream, MAX_CARRY_BYTES};
pub use types::{
    BackpressurePolicy, ByteDirection, ClientFilter, ClientMetadata, ClientPredicate,
    DefaultTelnetPolicy, InterceptResult, SessionLifecycle, TelnetPolicy, UpstreamPipe,
    WireEventKind, DEFAULT_QUEUE_CAPACITY, MAX_ID_BYTES, MAX_QUEUE_CAPACITY,
};

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks state that no holder leaves half-written, so a panic elsewhere does
/// not make it unusable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
