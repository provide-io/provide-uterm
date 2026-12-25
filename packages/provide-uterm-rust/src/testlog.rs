// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the unit tests' process logs.

use std::io::{self, Write};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

#[derive(Clone, Default)]
struct Records(Arc<Mutex<Vec<u8>>>);

impl Write for Records {
    fn write(&mut self, record: &[u8]) -> io::Result<usize> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.extend_from_slice(record);
        Ok(record.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

static RECORDS: LazyLock<Records> = LazyLock::new(|| {
    let records = Records::default();
    provide_telemetry::set_log_output(records.clone());
    records
});

/// The records with `text` in them, logged by any test since the first call.
/// Call it once before what logs, and look for text no other test logs.
pub(crate) fn logged(text: &str) -> Vec<String> {
    let held = RECORDS.0.lock().unwrap_or_else(PoisonError::into_inner);
    String::from_utf8_lossy(&held)
        .lines()
        .filter(|line| line.contains(text))
        .map(str::to_owned)
        .collect()
}
