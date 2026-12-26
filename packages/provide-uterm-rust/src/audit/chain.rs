// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Writing the tamper-evident audit log. Reference
//! `provide.uterm.server.audit_chain` and `resume_audit_chain`.
//!
//! Each record carries the hash of the one before it, so a change anywhere but
//! at the end shows. For the end there is the head the control plane remembers.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::{
    announce, canonical_payload, compute_record_hash, parse_record, torn, verify_audit_log_through,
    ExpectedHead, GENESIS_HASH,
};
use crate::controlplane::{ControlPlaneError, Engine};
use crate::hub::SharedClock;
use crate::pycompat::{dumps, dumps_map, DumpsOptions};

/// Why the chain could not be written, read or remembered.
#[derive(Debug, thiserror::Error)]
pub enum AuditChainError {
    /// The file.
    #[error("audit log: {0}")]
    Io(#[from] io::Error),
    /// The control plane.
    #[error("control plane: {0}")]
    ControlPlane(#[from] ControlPlaneError),
    /// The sequence numbers are used up.
    #[error("the audit log's sequence numbers are used up")]
    Exhausted,
}

/// What is recorded. `detail` is a JSON object and holds no secret.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEvent {
    /// What was done, such as `session.create`.
    pub action: String,
    /// The subject who did it.
    pub principal: String,
    /// The tenant within which that is a name.
    pub tenant_id: Option<String>,
    /// The session it was done to, if any.
    pub session_id: String,
    /// The session's tenant.
    pub session_tenant_id: Option<String>,
    /// Where the request came from.
    pub source_ip: String,
    /// Whatever else is worth knowing.
    pub detail: Value,
}

/// The last record.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Head {
    seq: i64,
    hash: String,
}

/// Where a log without records ends.
impl Default for Head {
    fn default() -> Self {
        Self {
            seq: 0,
            hash: GENESIS_HASH.to_owned(),
        }
    }
}

/// What a start finds.
struct Found {
    /// Where the log ends.
    head: Head,
    /// The alarm to raise about it.
    alarm: Option<AuditEvent>,
    /// Records past the head the control plane remembers, which it does not
    /// vouch for.
    ahead: i64,
    /// The record a crash left half written, which was cut off.
    cut: Option<String>,
}

/// What a writer knows of its file.
#[derive(Debug, Default)]
struct Written {
    /// `None` until the file has been read.
    head: Option<Head>,
    /// Where the whole records end, if a part of one is behind them.
    torn_at: Option<u64>,
}

/// The writer of `audit.chain_file`: JSON lines, readable by the owner only,
/// each on disk before the next begins.
///
/// Its methods wait for the disk: call them from a blocking task. There must be
/// one writer to a file.
pub struct AuditChain {
    path: PathBuf,
    clock: SharedClock,
    engine: Option<Arc<dyn Engine>>,
    written: Mutex<Written>,
}

impl std::fmt::Debug for AuditChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditChain")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl AuditChain {
    /// A writer that continues the log at `path`, or begins it. `engine`
    /// remembers the head, without which removing the last records goes
    /// unnoticed.
    #[must_use]
    pub fn new(
        path: impl Into<PathBuf>,
        clock: SharedClock,
        engine: Option<Arc<dyn Engine>>,
    ) -> Self {
        Self {
            path: path.into(),
            clock,
            engine,
            written: Mutex::default(),
        }
    }

    fn written(&self) -> MutexGuard<'_, Written> {
        // Each part changes in one assignment, so a panic leaves it whole.
        self.written.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Verifies the log and picks up where it ends. [`AuditChain::append`] does
    /// it when nobody else has.
    ///
    /// A log that was tampered with raises an alarm in the log and is written
    /// on: refusing to would let whoever broke it stop the server.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or the head not be remembered.
    pub fn resume(&self) -> Result<(), AuditChainError> {
        self.read(&mut self.written())?;
        self.checkpoint()
    }

    /// Finds out where the log ends, unless that is known. Raises the alarm if
    /// it is not as it was left.
    fn read(&self, written: &mut Written) -> Result<(), AuditChainError> {
        if written.head.is_some() {
            return Ok(());
        }
        let Found {
            head,
            alarm,
            ahead,
            cut,
        } = self.verified()?;
        if let Some(alarm) = alarm {
            super::log().error(&format!("audit_chain_integrity_alarm {}", alarm.detail));
            announce(&alarm, self.clock.wall());
        }
        if ahead > 0 {
            // No proof of a crash: whoever can write the file can append to it.
            super::log().warn(&format!(
                "audit_chain_ahead_of_checkpoint checkpoint_seq={} head_seq={}: the last run did \
                 not shut down cleanly",
                head.seq.saturating_sub(ahead),
                head.seq
            ));
        }
        written.head = Some(head);
        if let Some(text) = cut {
            let cut = event("audit.torn_record_cut", json!({"text": text}));
            super::log()
                .warn("audit_chain_torn_record_cut: the last run did not shut down cleanly");
            announce(&cut, self.clock.wall());
            // The records to come matter more than this one.
            if let Err(error) = self.add(written, &cut) {
                super::log().warn(&format!("audit_torn_record_not_recorded error={error}"));
            }
        }
        Ok(())
    }

    /// Where the log ends, and what to say about it.
    fn verified(&self) -> Result<Found, AuditChainError> {
        let known = match self.engine.as_ref().map(|engine| engine.audit_head()) {
            Some(Ok(head)) => head,
            Some(Err(error)) => {
                // The records of today matter more than the check of the old.
                super::log().error(&format!("audit_head_unavailable error={error}"));
                None
            }
            None => None,
        };
        // A head without records says nothing.
        let known = known.filter(|head| head.seq > 0).map(|head| ExpectedHead {
            seq: head.seq.into(),
            hash: head.record_hash,
        });
        let known_seq = known.as_ref().map(|head| head.seq);
        // A record is on disk before its head is remembered. The log may go on
        // past that one, but has to have it: or records were cut off.
        let mut result = verify_audit_log_through(&self.path, known.clone())?;
        let cut = if self.path.is_file() {
            torn::mend(&self.path, known.clone()).unwrap_or_else(|error| {
                super::log().warn(&format!("audit_chain_not_mended error={error}"));
                None
            })
        } else {
            None
        };
        if cut.is_some() {
            result = verify_audit_log_through(&self.path, known)?;
        }
        // No log and nothing known of one is a first start.
        let is_alarming = !result.ok && (known_seq.is_some() || self.path.exists());
        let alarm = is_alarming.then(|| {
            let reason = result.reason.as_deref().unwrap_or_default();
            let bad = result.first_bad_seq.and_then(|seq| i64::try_from(seq).ok());
            let detail = json!({"reason": reason, "first_bad_seq": bad});
            event("audit.chain_integrity_alarm", detail)
        });
        // Where the file ends, whatever was known: the records to come must
        // follow the last one there is.
        let seq = result.head_seq.and_then(|seq| i64::try_from(seq).ok());
        let head = match seq.zip(result.head_hash) {
            Some((seq, hash)) => Head { seq, hash },
            None => Head::default(),
        };
        let ahead = known_seq.filter(|_| alarm.is_none());
        let ahead = ahead.and_then(|seq| i64::try_from(seq).ok());
        let ahead = ahead.map_or(0, |seq| head.seq.saturating_sub(seq));
        Ok(Found {
            head,
            alarm,
            ahead,
            cut: cut.map(|cut| String::from_utf8_lossy(&cut).into_owned()),
        })
    }

    /// Appends a record and waits until it is on disk.
    ///
    /// # Errors
    ///
    /// When it is not. The chain stays whole, without the record.
    pub fn append(&self, event: &AuditEvent) -> Result<(), AuditChainError> {
        let mut written = self.written();
        self.read(&mut written)?;
        self.add(&mut written, event)
    }

    fn add(&self, written: &mut Written, event: &AuditEvent) -> Result<(), AuditChainError> {
        let head = written.head.get_or_insert_default();
        let seq = head.seq.checked_add(1).ok_or(AuditChainError::Exhausted)?;
        let (line, hash) = self.line(seq, &head.hash, event);
        write_line(&self.open()?, &mut written.torn_at, &line)?;
        *head = Head { seq, hash };
        Ok(())
    }

    fn open(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            let file = options.mode(0o600).open(&self.path)?;
            // It may have been there with looser permissions.
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            Ok(file)
        }
        #[cfg(not(unix))]
        options.open(&self.path)
    }

    /// The line of a record, and its hash.
    fn line(&self, seq: i64, prev: &str, event: &AuditEvent) -> (String, String) {
        let monotonic = Duration::try_from_secs_f64(self.clock.monotonic());
        let monotonic = u64::try_from(monotonic.unwrap_or_default().as_nanos());
        let record = |detail: &Value| -> Map<String, Value> {
            let fields = [
                ("seq", json!(seq)),
                ("ts", json!(self.clock.wall())),
                ("mono_ns", json!(monotonic.unwrap_or(u64::MAX))),
                ("action", json!(event.action)),
                ("principal", json!(event.principal)),
                ("tenant_id", json!(event.tenant_id)),
                ("session_id", json!(event.session_id)),
                ("session_tenant_id", json!(event.session_tenant_id)),
                ("source_ip", json!(event.source_ip)),
                ("detail", detail.clone()),
                ("prev_hash", json!(prev)),
            ];
            let fields = fields.map(|(name, value)| (name.to_owned(), value));
            fields.into_iter().collect()
        };
        sealed(record(&event.detail)).unwrap_or_else(|| {
            // Details may come out of a request, and JSON can say what does not
            // read back the same: a number past every float, a nesting that is
            // too deep one level down. Such a record would break the chain for
            // all that follow, so it holds their text.
            let text = dumps(&event.detail, &DumpsOptions::COMPACT);
            let whole = record(&json!({"unrepresentable": text}));
            seal(whole)
        })
    }

    /// Has the control plane remember the head, which never goes backwards.
    ///
    /// # Errors
    ///
    /// When it cannot.
    pub fn checkpoint(&self) -> Result<(), AuditChainError> {
        let Some(engine) = &self.engine else {
            return Ok(());
        };
        let head = self.written().head.clone();
        if let Some(head) = head.filter(|head| head.seq > 0) {
            engine.set_audit_head(head.seq, &head.hash)?;
        }
        Ok(())
    }
}

/// Completes a record with its hash.
fn seal(mut record: Map<String, Value>) -> (String, String) {
    let hash = compute_record_hash(&canonical_payload(&record));
    record.insert("record_hash".to_owned(), json!(hash));
    let mut line = dumps_map(&record, &DumpsOptions::WIRE);
    line.push('\n');
    (line, hash)
}

/// [`seal`], if whoever reads the line will find the hash to be right.
fn sealed(record: Map<String, Value>) -> Option<(String, String)> {
    let (line, hash) = seal(record);
    let read = parse_record(line.trim_end_matches('\n'))?;
    let found = compute_record_hash(&canonical_payload(read.as_object()?));
    (found == hash).then_some((line, hash))
}

/// An event of the log's own.
fn event(action: &str, detail: Value) -> AuditEvent {
    AuditEvent {
        action: action.to_owned(),
        principal: String::new(),
        tenant_id: None,
        session_id: String::new(),
        session_tenant_id: None,
        source_ip: String::new(),
        detail,
    }
}

/// What a record needs of its file.
trait LogFile {
    fn length(&self) -> io::Result<u64>;
    /// Writes all of `data` at the end.
    fn write(&self, data: &[u8]) -> io::Result<()>;
    /// Waits until it is on disk.
    fn sync(&self) -> io::Result<()>;
    fn cut(&self, length: u64) -> io::Result<()>;
}

impl LogFile for File {
    fn length(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        let mut file = self;
        file.write_all(data)
    }

    fn sync(&self) -> io::Result<()> {
        self.sync_data()
    }

    fn cut(&self, length: u64) -> io::Result<()> {
        self.set_len(length)
    }
}

/// Writes a line whole and waits until it is on disk, or takes back what there
/// is of it: behind half a line no record could be read. Until that succeeds
/// nothing is written.
fn write_line(file: &impl LogFile, torn_at: &mut Option<u64>, line: &str) -> io::Result<()> {
    if let Some(whole) = *torn_at {
        // Another file may be there by now, which must not become longer.
        if file.length()? > whole {
            file.cut(whole)?;
        }
        *torn_at = None;
    }
    let whole = file.length()?;
    let written = file.write(line.as_bytes()).and_then(|()| file.sync());
    // The first failure is the one to report.
    if written.is_err() && file.cut(whole).is_err() {
        *torn_at = Some(whole);
    }
    written
}

#[cfg(test)]
#[path = "chain_tests.rs"]
mod tests;
