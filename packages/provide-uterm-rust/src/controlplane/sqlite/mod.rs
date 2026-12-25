// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The durable `SQLite` backend.
//!
//! # Compatibility
//!
//! The schema text is byte-identical to the Python and Go backends', every
//! column is a scalar, and booleans are stored as `0`/`1`, so a database
//! written by any port is read by every other.
//!
//! # Connection model
//!
//! One connection, one transaction at a time. [`begin`](Engine::begin) takes
//! the connection out of its slot and issues `BEGIN IMMEDIATE`; closing or
//! dropping the transaction puts it back. A caller that cannot get the
//! connection within [`LOCK_TIMEOUT`] gets [`ControlPlaneError::Busy`] where
//! the Go port would block for ever.
//!
//! # Files
//!
//! Missing parent directories are created with mode `0755`. The database file
//! itself gets `SQLite`'s default mode (`0644` less the umask), as in the Go
//! and Python ports. It holds live tokens and console passwords, so its
//! directory should be private to the server's user.

mod connection;
mod migration;
mod rows;
mod schema;
mod stores;
mod transaction;

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use super::limits::time;
use super::{
    AuditHead, Config, ControlPlaneError, Engine, EngineCapabilities, Result, Transaction,
};
pub use connection::resolve_database_path;
use transaction::SqliteTransaction;

/// How long to wait for another process's lock on the database file.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for this engine's connection.
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Wall-clock epoch seconds.
type Clock = dyn Fn() -> f64 + Send + Sync;

/// Where the engine's one connection is.
enum Slot {
    Disconnected,
    Idle(Connection),
    InUse,
}

/// State shared by an engine and its transactions.
struct Shared {
    database_url: String,
    lock_timeout: Duration,
    clock: Box<Clock>,
    slot: Mutex<Slot>,
    returned: Condvar,
}

impl Shared {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until no transaction holds the connection.
    fn free_slot(&self) -> Result<MutexGuard<'_, Slot>> {
        let (slot, _) = self
            .returned
            .wait_timeout_while(self.slot(), self.lock_timeout, |slot| {
                matches!(slot, Slot::InUse)
            })
            .unwrap_or_else(PoisonError::into_inner);
        if matches!(*slot, Slot::InUse) {
            return Err(ControlPlaneError::Busy);
        }
        Ok(slot)
    }

    /// Takes the connection, opening it if needed.
    fn take(&self) -> Result<Connection> {
        let mut slot = self.free_slot()?;
        match std::mem::replace(&mut *slot, Slot::InUse) {
            Slot::Idle(connection) => Ok(connection),
            Slot::Disconnected | Slot::InUse => match connection::connect(&self.database_url) {
                Ok(connection) => Ok(connection),
                Err(error) => {
                    *slot = Slot::Disconnected;
                    drop(slot);
                    self.returned.notify_one();
                    Err(error)
                }
            },
        }
    }

    /// Returns the connection taken by [`take`](Self::take).
    fn put(&self, connection: Connection) {
        *self.slot() = Slot::Idle(connection);
        self.returned.notify_one();
    }

    /// Runs `work` on the connection, outside any transaction.
    fn with<T>(&self, work: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut connection = self.take()?;
        let result = work(&mut connection);
        self.put(connection);
        result
    }
}

/// The durable engine.
pub struct SqliteEngine {
    capabilities: EngineCapabilities,
    shared: Arc<Shared>,
}

impl SqliteEngine {
    /// An engine for `config`; nothing is opened yet.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self::with_clock(config, || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |elapsed| elapsed.as_secs_f64())
        })
    }

    /// [`new`](Self::new) with the epoch-seconds clock behind the internal
    /// time columns (migration, audit-head and lease-clear times).
    #[must_use]
    pub fn with_clock(config: Config, clock: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        Self::build(config, Box::new(clock), LOCK_TIMEOUT)
    }

    fn build(config: Config, clock: Box<Clock>, lock_timeout: Duration) -> Self {
        let config = config.normalized();
        Self {
            capabilities: config.capabilities,
            shared: Arc::new(Shared {
                database_url: config.database_url,
                lock_timeout,
                clock,
                slot: Mutex::new(Slot::Disconnected),
                returned: Condvar::new(),
            }),
        }
    }

    fn transaction(&self) -> Result<SqliteTransaction> {
        SqliteTransaction::begin(Arc::clone(&self.shared))
    }
}

/// The reaping statements; `?1` is the cutoff.
const REAP: [&str; 5] = [
    "DELETE FROM cp_resume_tokens WHERE (revoked_at IS NOT NULL AND revoked_at < ?1) OR expires_at < ?1",
    "DELETE FROM cp_session_tokens WHERE (revoked_at IS NOT NULL AND revoked_at < ?1) \
     OR (expires_at IS NOT NULL AND expires_at < ?1)",
    "DELETE FROM cp_sessions WHERE deleted_at IS NOT NULL AND deleted_at < ?1",
    "DELETE FROM cp_leases WHERE (deleted_at IS NOT NULL AND deleted_at < ?1) OR lease_expires_at < ?1",
    "DELETE FROM cp_approvals WHERE resolved_at IS NOT NULL AND resolved_at < ?1",
];

impl Engine for SqliteEngine {
    fn capabilities(&self) -> EngineCapabilities {
        self.capabilities
    }

    fn open(&self) -> Result<()> {
        self.shared.with(|_| Ok(()))
    }

    fn close(&self) -> Result<()> {
        let mut slot = self.shared.free_slot()?;
        match std::mem::replace(&mut *slot, Slot::Disconnected) {
            Slot::Idle(connection) => connection.close().map_err(|(_, error)| error.into()),
            Slot::Disconnected | Slot::InUse => Ok(()),
        }
    }

    fn migrate(&self) -> Result<()> {
        let now = (self.shared.clock)();
        self.shared
            .with(|connection| migration::apply(connection, now))
            .map_err(|error| match error {
                ControlPlaneError::Connection(message) => ControlPlaneError::Migration(format!(
                    "failed to initialize sqlite control-plane connection: {message}"
                )),
                other => other,
            })
    }

    fn begin(&self) -> Result<Box<dyn Transaction>> {
        Ok(Box::new(self.transaction()?))
    }

    fn reap(&self, now: f64, retention_s: u32) -> Result<usize> {
        time("now", now)?;
        let cutoff = now - f64::from(retention_s);
        let mut tx = self.transaction()?;
        let mut deleted = 0;
        for statement in REAP {
            deleted += tx.connection()?.execute(statement, [cutoff])?;
        }
        tx.commit()?;
        // The checkpoint cannot run inside a transaction. It is best effort:
        // a reader in another process may hold it off until the next reap.
        let _ = self.shared.with(|connection| {
            Ok(connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?)
        });
        Ok(deleted)
    }

    fn audit_head(&self) -> Result<Option<AuditHead>> {
        self.shared.with(|connection| {
            Ok(connection
                .query_row(
                    "SELECT seq, record_hash FROM cp_audit_head WHERE id = 1",
                    [],
                    |row| {
                        Ok(AuditHead {
                            seq: row.get(0)?,
                            record_hash: row.get(1)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    fn set_audit_head(&self, seq: i64, record_hash: &str) -> Result<()> {
        AuditHead::validate(seq, record_hash)?;
        let now = (self.shared.clock)();
        let mut tx = self.transaction()?;
        tx.connection()?.execute(
            "INSERT INTO cp_audit_head(id, seq, record_hash, updated_at) VALUES (1, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET \
             seq = excluded.seq, record_hash = excluded.record_hash, updated_at = excluded.updated_at \
             WHERE excluded.seq > cp_audit_head.seq",
            params![seq, record_hash, now],
        )?;
        tx.commit()
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_faults;
