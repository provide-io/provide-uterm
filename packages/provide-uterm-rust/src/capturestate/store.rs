// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sessions kept and the ones that ended.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use thiserror::Error;

use super::files::{errno_name, Disk, WriteError, TEMPORARY_PREFIX};
use super::record::{login_identity, pam_user, CaptureRecord, RecordError, RecordKind, CONNECTOR};
use super::{info, warn};
use crate::hub::SharedClock;
use crate::serverconfig::{SessionDefinition, SessionPersistenceConfig, Visibility};

/// The most previous sessions kept for one owner, the oldest going first, so
/// that logging in and out all day does not fill the disk. A session without
/// an owner counts against the user its id names.
pub const PREVIOUS_PER_OWNER: usize = 20;

/// How often the previous sessions past their days are to be removed.
pub const PRUNE_INTERVAL_S: f64 = 3600.0;

const SECONDS_PER_DAY: f64 = 86_400.0;

/// Why there can be no store. The server does not start.
#[derive(Debug, Error)]
pub enum CaptureStateError {
    /// A feature is on, and there is nowhere to put the files.
    #[error(
        "session_persistence.state_dir is required when session_persistence.persist_capture \
         is on or session_persistence.previous_keep_days is above 0"
    )]
    NoStateDir,
    /// A number outside its range, in a configuration that was not checked.
    #[error("{0} is out of range")]
    OutOfRange(&'static str),
    /// The directory is not this user's, or others may use it.
    #[error("session_persistence.state_dir {0}")]
    NotPrivate(RecordError),
    /// The directory could not be made.
    #[error("session_persistence.state_dir {path}: cannot create: {reason}")]
    CannotCreate {
        /// The directory.
        path: String,
        /// The name of the error.
        reason: String,
    },
}

/// The changed previous session was not written. The file and the listing are
/// as they were; the log says why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("previous session not saved")]
pub struct NotSaved;

/// What to change of a previous session; `None` leaves it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviousChanges {
    /// Whose it is.
    pub owner: Option<String>,
    /// Who may see it.
    pub visibility: Option<Visibility>,
}

/// The screen a session had before the restart.
#[derive(Clone, PartialEq, Eq)]
pub struct RestoredScreen {
    /// The screen as ANSI text.
    pub screen: String,
    /// Its width.
    pub cols: u32,
    /// Its height.
    pub rows: u32,
}

impl std::fmt::Debug for RestoredScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestoredScreen")
            .field("bytes", &self.screen.len())
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .finish()
    }
}

/// Whom a previous session counts against. An owner is never the PAM user of
/// the same name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Bucket {
    Owner(String),
    PamUser(Option<String>),
}

impl Bucket {
    fn of(record: &CaptureRecord) -> Self {
        match &record.definition.owner {
            Some(owner) => Self::Owner(owner.clone()),
            None => Self::PamUser(pam_user(record.session_id()).map(str::to_owned)),
        }
    }
}

fn newest_first(a: &CaptureRecord, b: &CaptureRecord) -> std::cmp::Ordering {
    let ended = |record: &CaptureRecord| record.ended_at.unwrap_or_default();
    ended(b)
        .total_cmp(&ended(a))
        .then_with(|| a.session_id().cmp(b.session_id()))
}

#[derive(Default)]
struct State {
    records: HashMap<String, CaptureRecord>,
    /// Without their screens, so a listing reads no file.
    previous: HashMap<String, CaptureRecord>,
    /// The adopted sessions whose screen is yet to be painted back.
    restoring: HashSet<String>,
    /// What each session's writes take in turn.
    writers: HashMap<String, Arc<Mutex<()>>>,
}

impl State {
    /// Takes what is over the cap off the listing and gives the ids.
    fn prune_bucket(&mut self, bucket: &Bucket) -> Vec<String> {
        let listed = self.previous.values();
        let mut mine: Vec<_> = listed.filter(|one| Bucket::of(one) == *bucket).collect();
        mine.sort_unstable_by(|a, b| newest_first(a, b));
        let over = mine.iter().skip(PREVIOUS_PER_OWNER);
        let dropped: Vec<_> = over.map(|one| one.session_id().to_owned()).collect();
        for id in &dropped {
            self.previous.remove(id);
        }
        dropped
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing done under these locks leaves the state half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The files of the live and the previous capture sessions, and what is in
/// memory of the live ones.
///
/// No file is read or written under the store's own lock: a write takes its
/// session's, so it holds up neither a listing nor another session.
pub struct CaptureStateStore {
    directory: PathBuf,
    persist: bool,
    keep_days: u32,
    scrollback_lines: usize,
    clock: SharedClock,
    pub(super) disk: Disk,
    state: Mutex<State>,
}

impl std::fmt::Debug for CaptureStateStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureStateStore")
            .field("directory", &self.directory)
            .field("persist", &self.persist)
            .field("keep_days", &self.keep_days)
            .field("scrollback_lines", &self.scrollback_lines)
            .finish_non_exhaustive()
    }
}

/// The store the configuration asks for, `None` if it asks for none. Makes
/// the directory.
///
/// # Errors
///
/// The directory cannot be made or is not a private one of this user.
pub fn capture_state_from_config(
    config: &SessionPersistenceConfig,
    clock: SharedClock,
) -> Result<Option<CaptureStateStore>, CaptureStateError> {
    if !config.persist_capture && config.previous_keep_days == 0 {
        return Ok(None);
    }
    let directory = config
        .state_dir
        .as_ref()
        .ok_or(CaptureStateError::NoStateDir)?;
    let out_of_range = |name| move |_| CaptureStateError::OutOfRange(name);
    let days = u32::try_from(config.previous_keep_days)
        .map_err(out_of_range("session_persistence.previous_keep_days"))?;
    let lines = usize::try_from(config.previous_scrollback_lines).map_err(out_of_range(
        "session_persistence.previous_scrollback_lines",
    ))?;
    let store = CaptureStateStore::new(directory, config.persist_capture, days, lines, clock);
    match store.disk.make_directory(directory) {
        Ok(()) => Ok(Some(store)),
        Err(WriteError::Refused(why)) => Err(CaptureStateError::NotPrivate(why)),
        Err(WriteError::Io(error)) => Err(CaptureStateError::CannotCreate {
            path: directory.display().to_string(),
            reason: errno_name(&error),
        }),
    }
}

impl CaptureStateStore {
    /// A store in `directory`. `persist` writes the live sessions;
    /// `keep_days` above 0 keeps the previous ones, each with up to
    /// `scrollback_lines` rows of scrollback.
    #[must_use]
    pub fn new(
        directory: impl Into<PathBuf>,
        persist: bool,
        keep_days: u32,
        scrollback_lines: usize,
        clock: SharedClock,
    ) -> Self {
        Self {
            directory: directory.into(),
            persist,
            keep_days,
            // Only a previous session shows its scrollback.
            scrollback_lines: if keep_days == 0 { 0 } else { scrollback_lines },
            clock,
            disk: Disk::default(),
            state: Mutex::default(),
        }
    }

    /// Whether the live sessions are written.
    #[must_use]
    pub fn persist(&self) -> bool {
        self.persist
    }

    /// Whether a session that ends is kept.
    #[must_use]
    pub fn keeps_previous(&self) -> bool {
        self.keep_days > 0
    }

    /// How many rows of scrollback a session keeps.
    #[must_use]
    pub fn scrollback_lines(&self) -> usize {
        self.scrollback_lines
    }

    /// Whether this is a session the store keeps: a capture PAM made.
    #[must_use]
    pub fn tracks(definition: &SessionDefinition) -> bool {
        definition.connector_type == CONNECTOR && login_identity(&definition.session_id).is_some()
    }

    /// Keeps a session from now on, and gives what its recording goes under:
    /// `recording_instance`, or what a session kept already has.
    pub fn track(&self, definition: SessionDefinition, recording_instance: &str) -> String {
        let id = definition.session_id.clone();
        let new = || CaptureRecord::new(definition, recording_instance);
        let mut state = locked(&self.state);
        let record = state.records.entry(id).or_insert_with(new);
        record.recording_instance.clone()
    }

    /// Keeps a session read from its file, its screen to be painted back.
    pub fn adopt(&self, record: CaptureRecord) {
        let id = record.session_id().to_owned();
        let mut state = locked(&self.state);
        state.restoring.insert(id.clone());
        state.records.insert(id, record);
    }

    /// The screen an adopted session starts from, until
    /// [`restore_done`](Self::restore_done).
    #[must_use]
    pub fn pending_restore(&self, session_id: &str) -> Option<RestoredScreen> {
        let state = locked(&self.state);
        state.restoring.get(session_id)?;
        let record = state.records.get(session_id)?;
        Some(RestoredScreen {
            screen: record.screen.clone()?,
            cols: record.cols,
            rows: record.rows,
        })
    }

    /// The screen has been painted back, and is not to be again. A start that
    /// fails does not say this, and leaves it for the next.
    pub fn restore_done(&self, session_id: &str) {
        locked(&self.state).restoring.remove(session_id);
    }

    /// The scrollback of a kept session, for a connector to go on from.
    #[must_use]
    pub fn scrollback(&self, session_id: &str) -> Vec<String> {
        let state = locked(&self.state);
        let record = state.records.get(session_id);
        record.map(|r| r.scrollback.clone()).unwrap_or_default()
    }

    /// Takes over a changed definition, in memory only; [`flush`](Self::flush)
    /// writes it.
    pub fn set_definition(&self, definition: SessionDefinition) {
        if let Some(record) = locked(&self.state).records.get_mut(&definition.session_id) {
            record.definition = definition;
        }
    }

    /// Writes a kept session as it now is, if the live ones are written. A
    /// failure is logged: it costs a restart this session, not the session.
    pub fn flush(&self, session_id: &str) {
        if !self.persist {
            return;
        }
        let writer = self.writer(session_id);
        let _turn = locked(&writer);
        let record = locked(&self.state).records.get(session_id).cloned();
        if let Some(record) = record {
            self.write(RecordKind::Live, &record);
        }
    }

    /// Keeps the screen and the newest rows of the scrollback, and writes
    /// them as [`flush`](Self::flush) does.
    pub fn save_screen(&self, session_id: &str, screen: RestoredScreen, scrollback: &[String]) {
        let start = scrollback.len().saturating_sub(self.scrollback_lines);
        let newest = scrollback.get(start..).unwrap_or_default().to_vec();
        {
            let mut state = locked(&self.state);
            let Some(record) = state.records.get_mut(session_id) else {
                return;
            };
            record.screen = Some(screen.screen);
            (record.cols, record.rows) = (screen.cols, screen.rows);
            record.scrollback = newest;
            record.saved_at = self.clock.wall();
        }
        self.flush(session_id);
    }

    /// The session is gone. It becomes a previous one, or is forgotten.
    pub fn end(&self, session_id: &str) {
        let writer = self.writer(session_id);
        {
            let _turn = locked(&writer);
            let record = {
                let mut state = locked(&self.state);
                state.restoring.remove(session_id);
                state.records.remove(session_id)
            };
            if let Some(record) = record {
                self.finish(&record, self.clock.wall());
            }
        }
        self.release(session_id, writer);
    }

    /// Ends a session whose login was found gone at startup. It ended, at the
    /// latest, when its screen was last saved.
    pub fn end_record(&self, record: &CaptureRecord) {
        self.finish(record, record.saved_at);
    }

    fn finish(&self, record: &CaptureRecord, ended_at: f64) {
        // One past its days already is not written only to be removed.
        if self.keeps_previous() && record.screen.is_some() && ended_at >= self.cutoff() {
            let mut ended = record.clone();
            ended.ended_at = Some(ended_at);
            if self.write(RecordKind::Previous, &ended) {
                let dropped = {
                    let mut state = locked(&self.state);
                    let id = ended.session_id().to_owned();
                    state.previous.insert(id, ended.without_screen());
                    state.prune_bucket(&Bucket::of(&ended))
                };
                self.remove_previous(&dropped);
            }
        }
        let _ = fs::remove_file(self.path(RecordKind::Live, record.session_id()));
    }

    /// The lock of the session's files.
    pub(super) fn writer(&self, session_id: &str) -> Arc<Mutex<()>> {
        let mut state = locked(&self.state);
        let writer = state.writers.entry(session_id.to_owned());
        writer.or_default().clone()
    }

    /// Forgets the lock, unless somebody waits for it: they and the next
    /// writer would hold two different ones.
    fn release(&self, session_id: &str, writer: Arc<Mutex<()>>) {
        let mut state = locked(&self.state);
        drop(writer);
        let unused = |writer: &Arc<Mutex<()>>| Arc::strong_count(writer) == 1;
        if state.writers.get(session_id).is_some_and(unused) {
            state.writers.remove(session_id);
        }
    }

    /// When a previous session must have ended to be kept.
    fn cutoff(&self) -> f64 {
        self.clock.wall() - f64::from(self.keep_days) * SECONDS_PER_DAY
    }

    pub(super) fn path(&self, kind: RecordKind, session_id: &str) -> PathBuf {
        let directory = self.directory.join(kind.as_str());
        directory.join(format!("{session_id}.json"))
    }

    fn write(&self, kind: RecordKind, record: &CaptureRecord) -> bool {
        let write = || {
            // Fails unless the id is a PAM capture's, so it is a safe name.
            let content = record.encode()?;
            let directory = self.directory.join(kind.as_str());
            self.disk.make_directory(&self.directory)?;
            self.disk.make_directory(&directory)?;
            let name = format!("{}.json", record.session_id());
            self.disk.write_file(&directory, &name, &content)?;
            Ok::<_, WriteError>(())
        };
        let written = write();
        if let Err(error) = &written {
            warn(&format!(
                "capture_state_write_failed session_id={} error={error}",
                record.session_id()
            ));
        }
        written.is_ok()
    }

    fn read(&self, kind: RecordKind, session_id: &str) -> Result<CaptureRecord, RecordError> {
        let path = self.path(kind, session_id);
        let content = self.disk.read_file(&path);
        let record = content.and_then(|content| CaptureRecord::parse(&content, session_id, kind));
        if let Err(error) = &record {
            warn(&format!(
                "capture_state_file_ignored path={} error={error}",
                path.display()
            ));
        }
        record
    }

    /// The names in the directory of `kind`, sorted.
    pub(super) fn list(&self, kind: RecordKind) -> Result<Vec<String>, RecordError> {
        let directory = self.directory.join(kind.as_str());
        if self.disk.check_directory(&directory)?.is_none() {
            return Ok(Vec::new());
        }
        let entries = fs::read_dir(directory).and_then(Iterator::collect::<Result<Vec<_>, _>>);
        let entries = entries
            .map_err(|error| RecordError(format!("cannot list: {}", errno_name(&error)).into()))?;
        // The name of a file of ours is ASCII.
        let names = entries
            .iter()
            .filter_map(|e| e.file_name().into_string().ok());
        let mut names: Vec<_> = names.collect();
        names.sort_unstable();
        Ok(names)
    }

    /// What will not do is skipped with a warning: a server that cannot read
    /// its state starts without it.
    fn load(&self, kind: RecordKind) -> Vec<CaptureRecord> {
        let directory = self.directory.join(kind.as_str());
        let names = self.list(kind).unwrap_or_else(|error| {
            let path = directory.display();
            warn(&format!(
                "capture_state_dir_ignored path={path} error={error}"
            ));
            Vec::new()
        });
        let mut records = Vec::new();
        for name in names {
            if name.starts_with(TEMPORARY_PREFIX) {
                // Left by a write that a crash cut short.
                let _ = fs::remove_file(directory.join(name));
                continue;
            }
            let Some(session_id) = name.strip_suffix(".json").filter(|id| !id.is_empty()) else {
                continue;
            };
            let Ok(record) = self.read(kind, session_id) else {
                continue;
            };
            if !record.ignored_keys.is_empty() {
                // Expected after a downgrade.
                let keys = record.ignored_keys.join(",").escape_default().to_string();
                info(&format!(
                    "capture_state_keys_ignored session_id={session_id} keys={keys}"
                ));
            }
            records.push(record);
        }
        records
    }

    /// The live sessions that have a file.
    #[must_use]
    pub fn load_live(&self) -> Vec<CaptureRecord> {
        self.load(RecordKind::Live)
    }

    /// Lists the previous sessions that have a file, and removes the ones
    /// past their days.
    pub fn load_previous(&self) {
        let records = self.load(RecordKind::Previous).into_iter();
        let listed = records.map(|r| (r.session_id().to_owned(), r.without_screen()));
        let listed: Vec<_> = listed.collect();
        locked(&self.state).previous.extend(listed);
        self.prune();
    }

    /// Removes the previous sessions past their days, then the ones over
    /// their owner's cap.
    pub fn prune(&self) {
        let cutoff = self.cutoff();
        let dropped = {
            let mut state = locked(&self.state);
            let mut dropped = Vec::new();
            state.previous.retain(|id, record| {
                let kept = record.ended_at.unwrap_or_default() >= cutoff;
                if !kept {
                    dropped.push(id.clone());
                }
                kept
            });
            let buckets: HashSet<_> = state.previous.values().map(Bucket::of).collect();
            for bucket in buckets {
                dropped.extend(state.prune_bucket(&bucket));
            }
            dropped
        };
        self.remove_previous(&dropped);
    }

    /// Prunes now and then, for as long as it is polled.
    pub async fn prune_loop(self: Arc<Self>, every_s: f64) {
        loop {
            self.clock.sleep(every_s).await;
            let store = self.clone();
            if tokio::task::spawn_blocking(move || store.prune())
                .await
                .is_err()
            {
                return;
            }
        }
    }

    fn remove_previous(&self, session_ids: &[String]) {
        for id in session_ids {
            let _ = fs::remove_file(self.path(RecordKind::Previous, id));
        }
    }

    /// The previous sessions without their screens, the newest first.
    #[must_use]
    pub fn previous_sessions(&self) -> Vec<CaptureRecord> {
        let mut listed: Vec<_> = locked(&self.state).previous.values().cloned().collect();
        listed.sort_unstable_by(newest_first);
        listed
    }

    /// A previous session without its screen.
    #[must_use]
    pub fn previous_summary(&self, session_id: &str) -> Option<CaptureRecord> {
        locked(&self.state).previous.get(session_id).cloned()
    }

    /// A previous session with its screen, read from its file. `None` if it
    /// is not listed or the file can no longer be read.
    #[must_use]
    pub fn previous_session(&self, session_id: &str) -> Option<CaptureRecord> {
        // What is listed is a file of ours, so the id is a safe name.
        if !locked(&self.state).previous.contains_key(session_id) {
            return None;
        }
        self.read(RecordKind::Previous, session_id).ok()
    }

    /// Changes a previous session and gives it without its screen. The
    /// changes are the caller's to have judged.
    ///
    /// `None` if it is not listed, if its file can no longer be read, which
    /// takes it off the listing, or if the new owner's cap removed it.
    ///
    /// # Errors
    ///
    /// The file could not be written, and all is as it was.
    pub fn update_previous(
        &self,
        session_id: &str,
        changes: &PreviousChanges,
    ) -> Result<Option<CaptureRecord>, NotSaved> {
        let writer = self.writer(session_id);
        let updated = {
            let _turn = locked(&writer);
            self.update_locked(session_id, changes)
        };
        self.release(session_id, writer);
        updated
    }

    fn update_locked(
        &self,
        session_id: &str,
        changes: &PreviousChanges,
    ) -> Result<Option<CaptureRecord>, NotSaved> {
        let Some(mut record) = self.previous_session(session_id) else {
            locked(&self.state).previous.remove(session_id);
            return Ok(None);
        };
        if let Some(owner) = &changes.owner {
            record.definition.owner = Some(owner.clone());
        }
        if let Some(visibility) = changes.visibility {
            record.definition.visibility = visibility;
        }
        if !self.write(RecordKind::Previous, &record) {
            return Err(NotSaved);
        }
        let (dropped, kept) = {
            let mut state = locked(&self.state);
            let dropped = match state.previous.get_mut(session_id) {
                Some(listed) => {
                    *listed = record.without_screen();
                    state.prune_bucket(&Bucket::of(&record))
                }
                // Pruned while the file was written, which put it back.
                None => vec![session_id.to_owned()],
            };
            (dropped, state.previous.get(session_id).cloned())
        };
        self.remove_previous(&dropped);
        Ok(kept)
    }
}
