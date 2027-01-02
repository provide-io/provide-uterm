// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Swarm status samples, appended to a JSONL file and read back from its tail.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use super::core::{cancelled, Clock};
use super::models::{as_int, object, truncate, Object, SwarmStatus};
use super::{lock, log};
use crate::pycompat::{self, parse_int};

/// A sample file is rotated once it exceeds this size.
const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Sample files older than this many seconds are deleted at startup.
pub(super) const RETENTION_S: f64 = 7.0 * 86_400.0;
/// Most rows one read returns.
const MAX_ROWS: usize = 5000;
/// Most bytes one read takes from the end of the file.
const MAX_TAIL_BYTES: u64 = 64 * 1024 * 1024;
const CHUNK_BYTES: u64 = 64 * 1024;
const DEFAULT_DIR: &str = "logs/metrics";
const FILE_PREFIX: &str = "swarm_timeseries_";
const FILE_SUFFIX: &str = ".jsonl";
/// A drop in turns over this share of the previous total starts a new epoch.
const EPOCH_TURN_DROP_RATIO: f64 = 0.20;
/// ... provided it is also larger than this.
const EPOCH_TURN_DROP_MIN: i64 = 50;

/// Shapes the rows and the summary for a particular fleet.
pub trait TimeseriesPlugin: Send + Sync {
    /// Builds the row to record for `status`.
    fn build_row(&self, status: &SwarmStatus, reason: &str) -> Object;
    /// Summarises the trailing window.
    fn summary(&self, timeseries: &TimeseriesManager, window_minutes: i64) -> Object;
}

/// Records swarm samples and reads them back.
pub struct TimeseriesManager {
    path: PathBuf,
    dir: PathBuf,
    interval_s: u64,
    samples: AtomicU64,
    plugin: Option<Arc<dyn TimeseriesPlugin>>,
    max_bytes: u64,
    clock: Clock,
    file: Mutex<Option<File>>,
}

impl TimeseriesManager {
    /// Records under `dir` (empty for the default) every `interval_s`
    /// seconds, at least one. Old sample files are deleted.
    #[must_use]
    pub fn new(
        dir: &str,
        interval_s: u64,
        plugin: Option<Arc<dyn TimeseriesPlugin>>,
        clock: Clock,
    ) -> Self {
        let dir = PathBuf::from(if dir.is_empty() { DEFAULT_DIR } else { dir });
        if let Err(error) = fs::create_dir_all(&dir) {
            log::error(
                "timeseries_dir_failed",
                json!({"dir": dir.display().to_string(), "error": error.to_string()}),
            );
        }
        let stamp = jiff::Timestamp::from_second(truncate(clock()))
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y%m%d_%H%M%S")
            .to_string();
        let manager = Self {
            path: dir.join(format!("{FILE_PREFIX}{stamp}{FILE_SUFFIX}")),
            dir,
            interval_s: interval_s.max(1),
            samples: AtomicU64::new(0),
            plugin,
            max_bytes: MAX_FILE_BYTES,
            clock,
            file: Mutex::new(None),
        };
        manager.cleanup_old(RETENTION_S);
        manager
    }

    /// Rotates at `max_bytes` instead of the default size.
    #[cfg(test)]
    pub(super) fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// The file being written.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Seconds between samples.
    #[must_use]
    pub fn interval_s(&self) -> u64 {
        self.interval_s
    }

    /// Samples the background loop has taken so far.
    #[must_use]
    pub fn samples(&self) -> u64 {
        self.samples.load(Ordering::Relaxed)
    }

    /// Path, interval and sample count.
    #[must_use]
    pub fn info(&self) -> Object {
        object! {
            "path": self.path.display().to_string(),
            "interval_seconds": self.interval_s,
            "samples": self.samples(),
        }
    }

    /// The last `limit` rows (1 to 5000), from the current run only.
    #[must_use]
    pub fn recent(&self, limit: i64) -> Vec<Object> {
        trim_to_latest_epoch(self.read_tail(limit))
    }

    /// Summarises the trailing window, which only a plugin knows how to do.
    #[must_use]
    pub fn summary(&self, window_minutes: i64) -> Object {
        match &self.plugin {
            Some(plugin) => plugin.summary(self, window_minutes),
            None => object! {
                "window_minutes": window_minutes,
                "rows": 0,
                "error": "no timeseries plugin configured",
            },
        }
    }

    /// The last `limit` rows (1 to 5000). Lines that are not JSON objects are
    /// skipped, and a file that cannot be read has no rows.
    #[must_use]
    pub fn read_tail(&self, limit: i64) -> Vec<Object> {
        let limit = usize::try_from(limit).unwrap_or(1).clamp(1, MAX_ROWS);
        let Ok(mut file) = File::open(&self.path) else {
            return Vec::new();
        };
        read_tail_bytes(&mut file, limit)
            .map_or_else(|_| Vec::new(), |tail| parse_tail(&tail, limit))
    }

    /// Appends one sample, rotating a file that has grown too large.
    pub fn write_sample(&self, status: &SwarmStatus, reason: &str) {
        let row = match &self.plugin {
            Some(plugin) => plugin.build_row(status, reason),
            None => object! {
                "ts": (self.clock)(),
                "reason": reason,
                "total_agents": status.total_agents,
                "running": status.running,
                "completed": status.completed,
                "errors": status.errors,
                "stopped": status.stopped,
                "uptime_seconds": status.uptime_seconds,
            },
        };
        let mut file = lock(&self.file);
        if let Err(error) = self.append(&mut file, row) {
            *file = None;
            log::error(
                "failed_to_write_timeseries_sample",
                json!({"error": error.to_string()}),
            );
            return;
        }
        self.rotate_if_needed(&mut file);
    }

    fn append(&self, slot: &mut Option<File>, row: Object) -> io::Result<()> {
        let mut line = Value::Object(row).to_string();
        line.push('\n');
        let file = match slot {
            Some(file) => file,
            None => slot.insert(
                OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&self.path)?,
            ),
        };
        file.write_all(line.as_bytes())
    }

    fn rotate_if_needed(&self, file: &mut Option<File>) {
        if !fs::metadata(&self.path).is_ok_and(|m| m.len() > self.max_bytes) {
            return;
        }
        *file = None;
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        // The sample count only moves with the loop, so two rotations between
        // ticks would otherwise share a name and the second destroy the first.
        let archived = (0..1000)
            .map(|n| match n {
                0 => format!("{stem}_{}{FILE_SUFFIX}", self.samples()),
                n => format!("{stem}_{}_{n}{FILE_SUFFIX}", self.samples()),
            })
            .map(|name| self.dir.join(name))
            .find(|path| !path.exists());
        if let Some(archived) = archived {
            if fs::rename(&self.path, &archived).is_ok() {
                log::info(
                    "timeseries_rotated",
                    json!({"archived": archived.display().to_string()}),
                );
            }
        }
    }

    /// Deletes sample files last written over `retention_s` seconds ago.
    pub(super) fn cleanup_old(&self, retention_s: f64) {
        let cutoff = (self.clock)() - retention_s;
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if path == self.path || !name.starts_with(FILE_PREFIX) || !name.ends_with(FILE_SUFFIX) {
                continue;
            }
            let expired = fs::metadata(&path)
                .ok()
                .and_then(|m| modified_unix(&m))
                .is_some_and(|mtime| mtime < cutoff);
            if expired && fs::remove_file(&path).is_ok() {
                log::info(
                    "timeseries_cleanup",
                    json!({"path": path.display().to_string()}),
                );
            }
        }
    }

    /// Samples `status` at startup and then every interval, until `stop`.
    pub(super) async fn run(
        &self,
        status: impl Fn() -> SwarmStatus,
        mut stop: watch::Receiver<bool>,
    ) {
        let mut ticker = tokio::time::interval(Duration::from_secs(self.interval_s));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut reason = "startup";
        loop {
            tokio::select! {
                biased;
                () = cancelled(&mut stop) => return,
                _ = ticker.tick() => {
                    self.write_sample(&status(), reason);
                    self.samples.fetch_add(1, Ordering::Relaxed);
                    reason = "interval";
                }
            }
        }
    }
}

/// When a file was last written, as Unix seconds.
pub(super) fn modified_unix(metadata: &fs::Metadata) -> Option<f64> {
    let modified = metadata.modified().ok()?;
    Some(match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => after.as_secs_f64(),
        Err(before) => -before.duration().as_secs_f64(),
    })
}

/// Reads whole chunks from the end until they hold more than `limit` lines.
pub(super) fn read_tail_bytes<F: Read + Seek>(file: &mut F, limit: usize) -> io::Result<Vec<u8>> {
    let mut position = file.seek(SeekFrom::End(0))?;
    let mut chunks = Vec::new();
    let (mut newlines, mut taken) = (0, 0);
    while position > 0 && newlines < limit + 32 && taken < MAX_TAIL_BYTES {
        let size = CHUNK_BYTES.min(position);
        position -= size;
        file.seek(SeekFrom::Start(position))?;
        let mut chunk = Vec::new();
        file.by_ref().take(size).read_to_end(&mut chunk)?;
        newlines += chunk.split(|&b| b == b'\n').count() - 1;
        taken += size;
        chunks.push(chunk);
    }
    chunks.reverse();
    Ok(chunks.concat())
}

/// Parses the last `limit` lines. The newline ending the file does not start
/// another line, so a file of rows yields `limit` rows, not one fewer.
fn parse_tail(tail: &[u8], limit: usize) -> Vec<Object> {
    let tail = tail.strip_suffix(b"\n").unwrap_or(tail);
    let mut lines: Vec<&[u8]> = tail.rsplit(|&b| b == b'\n').take(limit).collect();
    lines.reverse();
    lines
        .into_iter()
        .filter_map(|line| pycompat::loads(std::str::from_utf8(line).ok()?).ok())
        .filter_map(|row| match row {
            Value::Object(row) => Some(row),
            _ => None,
        })
        .collect()
}

/// A count as Python's `int(value or 0)` reads it, including one in text.
fn count(row: &Object, key: &str) -> i64 {
    match row.get(key) {
        Some(Value::String(text)) => parse_int(text).unwrap_or(0),
        other => as_int(other),
    }
}

/// Drops the rows recorded before the fleet last restarted: where the turn
/// count fell sharply, or the agents went from some to none.
#[must_use]
pub fn trim_to_latest_epoch(mut rows: Vec<Object>) -> Vec<Object> {
    let counts: Vec<(i64, i64)> = rows
        .iter()
        .map(|row| (count(row, "total_turns"), count(row, "total_agents")))
        .collect();
    let starts_epoch = |&(_, pair): &(usize, &[(i64, i64)])| {
        let &[(prev_turns, prev_agents), (turns, agents)] = pair else {
            return false;
        };
        #[allow(clippy::cast_precision_loss)] // A fifth of a turn count needs no more.
        let scaled = truncate(prev_turns as f64 * EPOCH_TURN_DROP_RATIO);
        prev_turns.saturating_sub(turns) > scaled.max(EPOCH_TURN_DROP_MIN)
            || (prev_agents > 0 && agents == 0)
    };
    let start = counts
        .windows(2)
        .enumerate()
        .rfind(starts_epoch)
        .map_or(0, |(index, _)| index + 1);
    rows.drain(..start);
    rows
}
