// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A `BEGIN IMMEDIATE` transaction holding the engine's connection.

use std::sync::Arc;

use rusqlite::Connection;

use super::Shared;
use crate::controlplane::{
    ApprovalStore, ControlPlaneError, GraphicalTargetStore, LeaseStore, Result, SessionStore,
    SshKeyStore, TokenStore, Transaction,
};

/// An open transaction; `connection` is given back when it closes.
pub(super) struct SqliteTransaction {
    shared: Arc<Shared>,
    connection: Option<Connection>,
}

impl SqliteTransaction {
    pub(super) fn begin(shared: Arc<Shared>) -> Result<Self> {
        let connection = shared.take()?;
        if let Err(error) = connection.execute_batch("BEGIN IMMEDIATE") {
            shared.put(connection);
            return Err(error.into());
        }
        Ok(Self {
            shared,
            connection: Some(connection),
        })
    }

    /// The connection, while the transaction is open.
    pub(super) fn connection(&self) -> Result<&Connection> {
        self.connection.as_ref().ok_or(ControlPlaneError::Closed)
    }

    /// The engine's clock.
    pub(super) fn now(&self) -> f64 {
        (self.shared.clock)()
    }

    /// Ends the transaction with `statement` and gives the connection back.
    fn finish(&mut self, statement: &str) -> Result<()> {
        let Some(connection) = self.connection.take() else {
            return Ok(());
        };
        let result = connection.execute_batch(statement);
        // SQLite leaves the transaction open when COMMIT fails (on a busy
        // database, say). Returned like that, the connection would refuse
        // every later BEGIN.
        if !connection.is_autocommit() {
            let _ = connection.execute_batch("ROLLBACK");
        }
        self.shared.put(connection);
        Ok(result?)
    }
}

impl Drop for SqliteTransaction {
    fn drop(&mut self) {
        let _ = self.finish("ROLLBACK");
    }
}

impl Transaction for SqliteTransaction {
    fn commit(&mut self) -> Result<()> {
        self.finish("COMMIT")
    }

    fn rollback(&mut self) -> Result<()> {
        self.finish("ROLLBACK")
    }

    fn is_closed(&self) -> bool {
        self.connection.is_none()
    }

    fn session_store(&mut self) -> &mut dyn SessionStore {
        self
    }

    fn token_store(&mut self) -> &mut dyn TokenStore {
        self
    }

    fn approval_store(&mut self) -> &mut dyn ApprovalStore {
        self
    }

    fn lease_store(&mut self) -> &mut dyn LeaseStore {
        self
    }

    fn graphical_target_store(&mut self) -> &mut dyn GraphicalTargetStore {
        self
    }

    fn ssh_key_store(&mut self) -> &mut dyn SshKeyStore {
        self
    }
}
