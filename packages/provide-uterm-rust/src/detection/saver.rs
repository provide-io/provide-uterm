// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Persisting unique screens to disk.

use std::collections::{HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

use jiff::{tz::TimeZone, Timestamp};
use serde_json::Value;

use super::buffer::system_clock;
use super::compat::{py_int_or_0, py_truthy, str_or, trunc_i64};
use super::error::DetectionError;
use super::limits::{MAX_SAVED_HASHES, MAX_SCREEN_BYTES};
use super::models::Snapshot;

/// Writes one screen file.
pub type WriteFile = Box<dyn Fn(&Path, &str) -> io::Result<()> + Send>;

/// Saves unique screens into an organised directory tree.
pub struct ScreenSaver {
    base_dir: PathBuf,
    /// Empty means no namespace.
    namespace: String,
    enabled: bool,
    saved_hashes: HashSet<String>,
    /// Insertion order of `saved_hashes`, to bound it.
    saved_order: VecDeque<String>,
    write_file: WriteFile,
}

impl ScreenSaver {
    /// A saver rooted at `base_dir`; an empty namespace saves under `shared/`.
    ///
    /// # Errors
    /// [`DetectionError::InvalidParameter`] for a namespace that is not a
    /// single path component.
    pub fn new(
        base_dir: impl Into<PathBuf>,
        namespace: &str,
        enabled: bool,
    ) -> Result<Self, DetectionError> {
        check_component("namespace", namespace)?;
        Ok(Self {
            base_dir: base_dir.into(),
            namespace: namespace.to_owned(),
            enabled,
            saved_hashes: HashSet::new(),
            saved_order: VecDeque::new(),
            write_file: Box::new(|path, content| std::fs::write(path, content)),
        })
    }

    /// Replace the file writer.
    pub fn set_writer(&mut self, writer: WriteFile) {
        self.write_file = writer;
    }

    /// Enable or disable saving.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Set the namespace.
    ///
    /// # Errors
    /// [`DetectionError::InvalidParameter`] for a namespace that is not a
    /// single path component.
    pub fn set_namespace(&mut self, namespace: &str) -> Result<(), DetectionError> {
        check_component("namespace", namespace)?;
        namespace.clone_into(&mut self.namespace);
        Ok(())
    }

    /// Whether saving is enabled.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Current namespace, empty when unset.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Directory screens are written to.
    #[must_use]
    pub fn get_screens_dir(&self) -> PathBuf {
        if self.namespace.is_empty() {
            self.base_dir.join("shared").join("screens")
        } else {
            self.base_dir
                .join("games")
                .join(&self.namespace)
                .join("screens")
        }
    }

    /// Number of unique screens saved.
    #[must_use]
    pub fn get_saved_count(&self) -> usize {
        self.saved_hashes.len()
    }

    /// Forget which screens were saved.
    pub fn clear_saved_hashes(&mut self) {
        self.saved_hashes.clear();
        self.saved_order.clear();
    }

    /// Write a snapshot, returning the path, or `None` when skipped (disabled,
    /// missing data, or already saved and not `force`).
    ///
    /// # Errors
    /// An oversized screen, a prompt id or hash that would escape the screens
    /// directory, or an I/O failure.
    pub fn save_screen(
        &mut self,
        snapshot: &Snapshot,
        prompt_id: &str,
        force: bool,
    ) -> Result<Option<PathBuf>, DetectionError> {
        let screen = str_or(snapshot, "screen", "");
        let hash = str_or(snapshot, "screen_hash", "");
        if !self.enabled || screen.is_empty() || hash.is_empty() {
            return Ok(None);
        }
        if !force && self.saved_hashes.contains(hash) {
            return Ok(None);
        }
        if screen.len() > MAX_SCREEN_BYTES {
            return Err(DetectionError::ScreenTooLarge(screen.len()));
        }
        let short: String = hash.chars().take(8).collect();
        check_component("screen_hash", &short)?;
        check_component("prompt_id", prompt_id)?;
        let captured_at = snapshot
            .get("captured_at")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| system_clock()());

        let dir = self.get_screens_dir();
        std::fs::create_dir_all(&dir)?;
        let timestamp = local_time(captured_at, "%Y%m%d-%H%M%S");
        let suffix = if prompt_id.is_empty() {
            String::new()
        } else {
            format!("-{prompt_id}")
        };
        let path = resolve_file_path(&dir, &format!("{timestamp}-{short}{suffix}"), force)?;
        (self.write_file)(&path, &format_screen_file(snapshot, prompt_id, captured_at))?;
        self.remember(hash);
        Ok(Some(path))
    }

    fn remember(&mut self, hash: &str) {
        if self.saved_hashes.insert(hash.to_owned()) {
            self.saved_order.push_back(hash.to_owned());
        }
        while self.saved_order.len() > MAX_SAVED_HASHES {
            if let Some(oldest) = self.saved_order.pop_front() {
                self.saved_hashes.remove(&oldest);
            }
        }
    }
}

/// Text that becomes part of a path must not be able to leave its directory.
fn check_component(what: &str, value: &str) -> Result<(), DetectionError> {
    if value.contains(['/', '\\', '\0']) || value == "." || value == ".." {
        return Err(DetectionError::InvalidParameter(format!(
            "{what} must be a single path component"
        )));
    }
    Ok(())
}

fn local_time(seconds: f64, format: &str) -> String {
    let whole = seconds.floor();
    let nanos = i32::try_from(trunc_i64((seconds - whole) * 1e9)).unwrap_or(0);
    let at = Timestamp::new(trunc_i64(whole), nanos).unwrap_or_default();
    at.to_zoned_datetime(TimeZone::system())
        .strftime(format)
        .to_string()
}

/// A forced save that would overwrite gets a `-dupN` suffix.
fn resolve_file_path(dir: &Path, stem: &str, force: bool) -> Result<PathBuf, DetectionError> {
    let path = dir.join(format!("{stem}.txt"));
    if !force || !path.exists() {
        return Ok(path);
    }
    (1..10_000)
        .map(|i| dir.join(format!("{stem}-dup{i}.txt")))
        .find(|candidate| !candidate.exists())
        .ok_or_else(|| DetectionError::NoFreeFilename(format!("{stem}.txt")))
}

fn py_bool_str(v: Option<&Value>) -> &'static str {
    if py_truthy(v) {
        "True"
    } else {
        "False"
    }
}

fn format_screen_file(snapshot: &Snapshot, prompt_id: &str, captured_at: f64) -> String {
    let bar = "=".repeat(80);
    let cursor = snapshot.get("cursor").and_then(Value::as_object);
    let coord = |k| cursor.map_or(0, |c| py_int_or_0(c.get(k)));
    let size = |k, def| {
        snapshot
            .get(k)
            .and_then(Value::as_f64)
            .map_or(def, trunc_i64)
    };
    let mut lines = vec![
        bar.clone(),
        "SCREEN CAPTURE".to_owned(),
        bar.clone(),
        format!(
            "Timestamp: {}",
            local_time(captured_at, "%Y-%m-%d %H:%M:%S")
        ),
        format!("Hash: {}", str_or(snapshot, "screen_hash", "unknown")),
        format!("Cursor: ({}, {})", coord("x"), coord("y")),
        format!("Size: {}x{}", size("cols", 80), size("rows", 25)),
        format!("Terminal: {}", str_or(snapshot, "term", "ANSI")),
    ];
    if !prompt_id.is_empty() {
        lines.push(format!("Prompt ID: {prompt_id}"));
    }
    if let Some(detected) = snapshot.get("prompt_detected").and_then(Value::as_object) {
        let input_type = str_or(detected, "input_type", "unknown");
        lines.push(format!("Input Type: {input_type}"));
        lines.push(format!("Idle: {}", py_bool_str(detected.get("is_idle"))));
    }
    if let Some(v) = snapshot.get("cursor_at_end").filter(|v| !v.is_null()) {
        lines.push(format!("Cursor at End: {}", py_bool_str(Some(v))));
    }
    if let Some(since) = snapshot
        .get("time_since_last_change")
        .and_then(Value::as_f64)
    {
        lines.push(format!("Time Since Last Change: {since:.2}s"));
    }
    lines.push(bar);
    lines.push(String::new());
    lines.push(str_or(snapshot, "screen", "").to_owned());
    lines.join("\n")
}
