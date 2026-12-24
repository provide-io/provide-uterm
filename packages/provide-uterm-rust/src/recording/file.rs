// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The JSONL file store.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Map, Value};

use super::{
    instance, lifecycle_event, Event, Meta, MetaPath, Query, RecordingError, Result, Store,
    MAX_LINE_BYTES, MAX_OPEN_SESSIONS, MAX_SESSION_ID_BYTES,
};
use crate::fileio::secure_open_append;
use crate::pycompat::{dumps, loads, DumpsOptions};

/// How much of a recording's first line is read to find its instance. A
/// `log_start` line is small; a longer one is not one this store wrote.
const FIRST_LINE_LIMIT: u64 = 64 * 1024;

/// The reference's session-id rule. A "." is excluded, which is what keeps a
/// retired recording's name out of every session's reach.
static SESSION_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\A[\w\-]+\z").ok());

fn check_session_id(session_id: &str) -> Result<()> {
    let valid = session_id.len() <= MAX_SESSION_ID_BYTES
        && SESSION_ID.as_ref().is_some_and(|r| r.is_match(session_id));
    if valid {
        Ok(())
    } else {
        Err(RecordingError::InvalidSessionId)
    }
}

/// A unique name to move a superseded recording aside to. It keeps the
/// `.jsonl` suffix, so a retention sweep still ages it out.
#[must_use]
pub fn retired_name(session_id: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // The first four bytes of a v4 UUID are all from the OS CSPRNG.
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let nonce = nonce.get(..8).unwrap_or_default();
    format!("{session_id}.{nanos}-{nonce}.jsonl")
}

/// Opens for reading without following a symlink or waiting on a fifo.
fn open_for_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if path.is_symlink() {
        return Err(io::Error::other("refusing to follow a symlink"));
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// Reads one line of at most `max` bytes, newline included. `None` at the end
/// of the input.
fn read_line_bounded(
    reader: &mut impl io::BufRead,
    buf: &mut Vec<u8>,
    max: u64,
) -> Result<Option<()>> {
    buf.clear();
    if reader.take(max).read_until(b'\n', buf)? == 0 {
        return Ok(None);
    }
    let full = u64::try_from(buf.len()).map_or(true, |n| n >= max);
    if full && buf.last() != Some(&b'\n') {
        return Err(RecordingError::LineTooLong);
    }
    Ok(Some(()))
}

fn parse_line(line: &[u8]) -> Option<Event> {
    match loads(&String::from_utf8_lossy(line)) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// The instance that started the recording at `path`, if it can say.
fn instance_on_file(path: &Path) -> Option<String> {
    let mut reader = BufReader::new(open_for_read(path).ok()?);
    let mut line = Vec::new();
    read_line_bounded(&mut reader, &mut line, FIRST_LINE_LIMIT).ok()??;
    let start = parse_line(&line)?;
    if start.get("event")?.as_str()? != "log_start" {
        return None;
    }
    instance(start.get("data")?.as_object()?).map(str::to_owned)
}

/// Moves the recording at `path` aside unless `owner` started it.
fn retire_foreign(path: &Path, session_id: &str, owner: Option<&str>) -> Result<()> {
    if fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Ok(());
    }
    if owner.is_some() && instance_on_file(path).as_deref() == owner {
        return Ok(());
    }
    fs::rename(path, path.with_file_name(retired_name(session_id)))?;
    Ok(())
}

/// Writes the events as `json.dumps` lines. Nothing is written if any line is
/// too long to be read back.
pub(super) fn write_events(mut file: &File, events: &[Event]) -> Result<()> {
    let mut out = String::new();
    for event in events {
        let line = dumps(&Value::Object(event.clone()), &DumpsOptions::PYTHON_DEFAULT);
        if line.len() >= MAX_LINE_BYTES {
            return Err(RecordingError::LineTooLong);
        }
        out.push_str(&line);
        out.push('\n');
    }
    file.write_all(out.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// A file-backed [`Store`] with one JSONL file per session, opened owner-only
/// and without following a symlink.
#[derive(Debug)]
pub struct LocalFileStore {
    directory: PathBuf,
    files: Mutex<HashMap<String, File>>,
    max_open: usize,
}

impl LocalFileStore {
    /// A store rooted at `directory`, which is created on first use.
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            files: Mutex::new(HashMap::new()),
            max_open: MAX_OPEN_SESSIONS,
        }
    }

    /// Lowers or raises how many session files are held open at once.
    #[must_use]
    pub fn with_max_open(mut self, max_open: usize) -> Self {
        self.max_open = max_open;
        self
    }

    fn path(&self, session_id: &str) -> Result<PathBuf> {
        check_session_id(session_id)?;
        Ok(self.directory.join(format!("{session_id}.jsonl")))
    }

    fn files(&self) -> MutexGuard<'_, HashMap<String, File>> {
        // The map holds only handles; a panicking holder leaves it usable.
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The open handle for a session, opening it if need be.
    fn handle<'a>(
        &self,
        files: &'a mut HashMap<String, File>,
        session_id: &str,
        path: &Path,
    ) -> Result<&'a File> {
        if !files.contains_key(session_id) && files.len() >= self.max_open {
            return Err(RecordingError::Full("open sessions"));
        }
        Ok(match files.entry(session_id.to_owned()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(secure_open_append(path)?)
            }
        })
    }

    /// The session file as it stands, or `None` when it is absent or not a
    /// regular file.
    fn file_info(path: &Path) -> Option<fs::Metadata> {
        fs::symlink_metadata(path)
            .ok()
            .filter(fs::Metadata::is_file)
    }
}

impl Store for LocalFileStore {
    fn start_session(&self, session_id: &str, metadata: &Map<String, Value>) -> Result<()> {
        let path = self.path(session_id)?;
        let mut files = self.files();
        // A handle an earlier start left open is closed first: whether this
        // start continues that recording is decided from the file alone.
        files.remove(session_id);
        retire_foreign(&path, session_id, instance(metadata))?;
        let file = self.handle(&mut files, session_id, &path)?;
        write_events(
            file,
            &[lifecycle_event("log_start", session_id, metadata.clone())],
        )
    }

    fn append_events(&self, session_id: &str, events: &[Event]) -> Result<()> {
        let path = self.path(session_id)?;
        let mut files = self.files();
        write_events(self.handle(&mut files, session_id, &path)?, events)
    }

    fn retire_session(&self, session_id: &str) -> Result<()> {
        let path = self.path(session_id)?;
        let mut files = self.files();
        files.remove(session_id);
        retire_foreign(&path, session_id, None)
    }

    fn end_session(&self, session_id: &str) -> Result<()> {
        check_session_id(session_id)?;
        let Some(file) = self.files().remove(session_id) else {
            return Ok(());
        };
        write_events(
            &file,
            &[lifecycle_event("log_stop", session_id, Map::new())],
        )
    }

    fn recording_meta(&self, session_id: &str) -> Result<Meta> {
        let path = self.path(session_id)?;
        let mut meta = Meta {
            session_id: session_id.to_owned(),
            path: MetaPath::Missing,
            ..Meta::default()
        };
        if let Some(info) = Self::file_info(&path) {
            meta.exists = true;
            meta.size_bytes = info.len();
            meta.path = MetaPath::File(path);
        }
        Ok(meta)
    }

    fn get_entries(&self, session_id: &str, query: &Query) -> Result<Vec<Event>> {
        let path = self.path(session_id)?;
        let Ok(file) = open_for_read(&path) else {
            return Ok(Vec::new());
        };
        let mut reader = BufReader::new(file);
        let limit = query.page_size();
        let mut skip = query.skip();
        let mut entries = VecDeque::new();
        let mut line = Vec::new();
        let max = u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX);
        while read_line_bounded(&mut reader, &mut line, max)?.is_some() {
            let Some(item) = parse_line(&line).filter(|item| query.matches(item)) else {
                continue;
            };
            match skip.as_mut() {
                Some(left) if *left > 0 => *left -= 1,
                Some(_) => {
                    entries.push_back(item);
                    if entries.len() >= limit {
                        break;
                    }
                }
                // Tail: keep only the last `limit` events.
                None => {
                    if entries.len() >= limit {
                        entries.pop_front();
                    }
                    entries.push_back(item);
                }
            }
        }
        Ok(entries.into())
    }

    fn get_path(&self, session_id: &str) -> Result<Option<PathBuf>> {
        let path = self.path(session_id)?;
        Ok(Self::file_info(&path).map(|_| path))
    }
}
