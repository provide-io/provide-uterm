// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Schema migration and the version check.

use rusqlite::{Connection, TransactionBehavior};

use super::schema::{LATEST_VERSION, MIGRATIONS, VERSION_TABLE};
use crate::controlplane::{ControlPlaneError, Result};

/// The schema version, or 0 for a database without one.
fn current_version(connection: &Connection) -> rusqlite::Result<i64> {
    if !connection.table_exists(None, "cp_schema_version")? {
        return Ok(0);
    }
    connection.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM cp_schema_version",
        [],
        |row| row.get(0),
    )
}

fn failed(error: &rusqlite::Error) -> ControlPlaneError {
    ControlPlaneError::Migration(error.to_string())
}

/// Refuses a database written by a newer schema than this build knows.
pub(super) fn check_version(connection: &Connection) -> Result<()> {
    let version = current_version(connection).map_err(|error| failed(&error))?;
    if version > LATEST_VERSION {
        return Err(ControlPlaneError::Migration(format!(
            "database schema version {version} is newer than the supported {LATEST_VERSION}"
        )));
    }
    Ok(())
}

/// Applies the outstanding migrations, all or none.
pub(super) fn apply(connection: &mut Connection, now: f64) -> Result<()> {
    migrate(connection, now).map_err(|error| failed(&error))
}

fn migrate(connection: &mut Connection, now: f64) -> rusqlite::Result<()> {
    // Immediate, so two processes starting together take turns.
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(VERSION_TABLE)?;
    let current = current_version(&tx)?;
    for (version, script) in MIGRATIONS {
        if version > current {
            tx.execute_batch(script)?;
            tx.execute(
                "INSERT INTO cp_schema_version(version, applied_at) VALUES(?, ?)",
                (version, now),
            )?;
        }
    }
    tx.commit()
}
