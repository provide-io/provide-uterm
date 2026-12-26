// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The control plane: durable session, token, approval, lease and
//! graphical-target records behind one transactional [`Engine`] trait.
//!
//! Two backends implement it. [`memory`] is volatile and snapshot-isolated;
//! [`sqlite`] is durable and reads and writes the same database files as the
//! Python, Go and C# ports. [`bootstrap::new`] picks one from a [`Config`].
//!
//! Every write is validated ([`limits`]) before it reaches a backend, every
//! value is bound as a statement parameter, and token values, target secrets
//! and command text never appear in `Debug` output.
//!
//! # Differences from the Go port
//!
//! * Stores are borrowed from the transaction (`tx.session_store()`) rather
//!   than looked up on the engine with a transaction argument, so passing one
//!   engine's transaction to another — a panic in Go — cannot be written.
//! * A transaction dropped without a commit rolls back.
//! * A store used after its transaction closed reports
//!   [`ControlPlaneError::Closed`]; Go silently runs it in autocommit mode.

pub mod bootstrap;
mod config;
mod engine;
mod error;
pub mod limits;
pub mod memory;
mod records;
pub mod sqlite;

pub use config::{Backend, Config, EngineCapabilities};
pub use engine::{
    ApprovalStore, Engine, GraphicalTargetStore, LeaseStore, SessionStore, SshKeyStore, TokenStore,
    Transaction,
};
pub use error::{ControlPlaneError, Result};
pub use records::{
    ApprovalRecord, ApprovalState, AuditHead, GraphicalTargetRecord, LeaseRecord, LifecycleState,
    ResumeTokenRecord, SessionRecord, SessionTokenRecord, SshKeyRecord, Visibility,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ssh_keys;
