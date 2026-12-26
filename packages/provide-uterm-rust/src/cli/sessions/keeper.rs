// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is kept of a PAM capture session ([`capturestate`]): its screen as it
//! settles and once more as the session stops, and its restoration at startup.
//!
//! [`capturestate`]: crate::capturestate

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::task::JoinHandle;

use super::{info, lock, warn, Inner};
use crate::capturestate::{
    login_identity, CaptureRecord, CaptureStateStore, LoginIdentity, RestoredScreen,
};
use crate::connectors::Connector;
use crate::defaults::RECORDED_SCREEN_SETTLE_S;
use crate::hub::SharedClock;
use crate::serverconfig::PamConfig;

/// How often, at most, a busy session's screen is written, in seconds. Each
/// write is a rename of a synced file.
const SCREEN_SAVE_INTERVAL_S: f64 = 1.0;

#[derive(Default)]
struct State {
    connector: Option<Arc<dyn Connector>>,
    /// Since when output waits for a screen.
    pending_since: Option<f64>,
    last_output_at: f64,
    last_saved_at: Option<f64>,
    last_saved: Option<String>,
    writing: Option<JoinHandle<()>>,
}

impl State {
    /// Whether a screen is due: output waits, has paused or gone on for an
    /// interval, and the last save is an interval old.
    fn due(&self, now: f64) -> bool {
        let Some(since) = self.pending_since else {
            return false;
        };
        let rested = |at: f64| now - at >= SCREEN_SAVE_INTERVAL_S;
        let quiet = now - self.last_output_at >= RECORDED_SCREEN_SETTLE_S;
        self.last_saved_at.is_none_or(rested) && (quiet || rested(since))
    }
}

impl Inner {
    /// Has a session go on whose login outlived the server.
    pub(super) fn restore(
        &self,
        store: &CaptureStateStore,
        pam: &PamConfig,
        record: CaptureRecord,
    ) {
        let id = record.session_id().to_owned();
        let socket = record.definition.connector_config.get("socket_path");
        let socket = socket.and_then(Value::as_str).unwrap_or_default();
        if !socket_confined(pam, socket) {
            warn(&format!(
                "capture_state_restore_refused session_id={id} reason=socket_not_confined"
            ));
            store.end_record(&record);
        } else if !login_identity(&id).is_some_and(login_alive) {
            info(&format!("capture_state_login_gone session_id={id}"));
            store.end_record(&record);
        } else if self.adopt(store, record) {
            info(&format!("capture_state_restored session_id={id}"));
        }
    }

    /// Puts a restored session among the others. `false` leaves its record for
    /// the next start: its id is taken, or there is no more room.
    pub(super) fn adopt(&self, store: &CaptureStateStore, record: CaptureRecord) -> bool {
        let id = record.session_id().to_owned();
        let mut sessions = lock(&self.sessions);
        if sessions.entries.contains_key(&id) || sessions.reserved.contains_key(&id) {
            return false;
        }
        if sessions.entries.len() >= self.max_sessions {
            warn(&format!(
                "capture_state_restore_skipped session_id={id} reason=session_limit"
            ));
            return false;
        }
        let definition = record.definition.clone();
        store.adopt(record);
        match self.entry(definition) {
            Ok(entry) => {
                sessions.entries.insert(id, Arc::new(entry));
                true
            }
            Err(error) => {
                warn(&format!(
                    "capture_state_restore_skipped session_id={id} reason={error}"
                ));
                false
            }
        }
    }
}

/// Keeps one capture session's screen in its store. It asks nothing of the
/// session's recording: it runs without one, and keeps the screen as it is.
pub(super) struct CaptureKeeper {
    store: Arc<CaptureStateStore>,
    session_id: String,
    clock: SharedClock,
    state: Mutex<State>,
}

/// A screen on its way into the store.
struct Screen {
    screen: RestoredScreen,
    scrollback: Vec<String>,
}

fn drawn(connector: &dyn Connector) -> Option<Screen> {
    let kept = connector.capture_state()?;
    let session = connector.session()?;
    let (cols, rows) = session.size();
    Some(Screen {
        screen: RestoredScreen {
            screen: session.ansi_screen(),
            cols: cols.into(),
            rows: rows.into(),
        },
        scrollback: kept.scrollback(),
    })
}

impl CaptureKeeper {
    pub(super) fn new(
        store: Arc<CaptureStateStore>,
        session_id: impl Into<String>,
        clock: SharedClock,
    ) -> Self {
        Self {
            store,
            session_id: session_id.into(),
            clock,
            state: Mutex::default(),
        }
    }

    /// Readies a connector that has not started: the rows that scrolled off
    /// its predecessor, and the screen a restart of the server left.
    pub(super) fn prepare(&self, connector: &dyn Connector) {
        let Some(kept) = connector.capture_state() else {
            return;
        };
        let (store, id) = (&self.store, self.session_id.as_str());
        kept.keep_scrollback(store.scrollback_lines(), &store.scrollback(id));
        let Some(restored) = store.pending_restore(id) else {
            return;
        };
        let size = u16::try_from(restored.cols).and_then(|cols| {
            let rows = u16::try_from(restored.rows)?;
            Ok((cols, rows))
        });
        let painted = size.is_ok_and(|(cols, rows)| {
            let painted = kept.restore_screen(&restored.screen, cols, rows);
            painted.is_ok()
        });
        if painted {
            // Painting it back changes nothing worth writing.
            lock(&self.state).last_saved = Some(restored.screen);
        } else {
            super::warn(&format!("capture_state_screen_refused session_id={id}"));
        }
    }

    /// The connector has started; its screen is what is kept from now on.
    pub(super) fn attach(&self, connector: Arc<dyn Connector>) {
        lock(&self.state).connector = Some(connector);
        // One that failed to start left the screen for the next.
        self.store.restore_done(&self.session_id);
    }

    /// There was output.
    pub(super) fn output(&self) {
        let now = self.clock.monotonic();
        let mut state = lock(&self.state);
        state.last_output_at = now;
        state.pending_since.get_or_insert(now);
    }

    /// Saves the screen in the background if one is due and has changed.
    pub(super) fn save_if_due(&self) {
        let connector = {
            let now = self.clock.monotonic();
            let mut state = lock(&self.state);
            let writing = state.writing.as_ref().is_some_and(|w| !w.is_finished());
            if writing || !state.due(now) {
                return;
            }
            state.last_saved_at = Some(now);
            state.pending_since = None;
            state.connector.clone()
        };
        // Drawn without the lock: it takes the session's own.
        let Some(screen) = connector.and_then(|connector| drawn(&*connector)) else {
            return;
        };
        let mut state = lock(&self.state);
        if state.last_saved.as_ref() == Some(&screen.screen.screen) {
            return;
        }
        state.last_saved = Some(screen.screen.screen.clone());
        state.writing = Some(self.write(screen));
    }

    fn write(&self, screen: Screen) -> JoinHandle<()> {
        let (store, id) = (Arc::clone(&self.store), self.session_id.clone());
        tokio::task::spawn_blocking(move || {
            store.save_screen(&id, screen.screen, &screen.scrollback);
        })
    }

    /// Waits for the save in progress.
    #[cfg(test)]
    #[cfg(unix)]
    pub(super) async fn written(&self) {
        let writing = lock(&self.state).writing.take();
        if let Some(writing) = writing {
            writing.await.expect("written");
        }
    }

    /// Saves the last screen of a session that is stopping, before its
    /// connector goes.
    pub(super) async fn save_last(&self) {
        let (writing, connector) = {
            let mut state = lock(&self.state);
            state.pending_since = None;
            (state.writing.take(), state.connector.take())
        };
        if let Some(writing) = writing {
            // Or it could overwrite this one.
            let _ = writing.await;
        }
        if let Some(screen) = connector.and_then(|connector| drawn(&*connector)) {
            lock(&self.state).last_saved = Some(screen.screen.screen.clone());
            let _ = self.write(screen).await;
        }
    }
}

/// `path` made absolute, `.` and `..` resolved in the text alone, as the
/// reference does before it compares two of them.
fn absolute(path: &Path) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for part in std::path::absolute(path).ok()?.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    Some(clean)
}

/// Whether a capture socket lies in the directory trusted with them: the
/// configured one, else the notify socket's. Without either any path will do.
/// A path read back from disk is trusted no further than one PAM sent.
pub(super) fn socket_confined(pam: &PamConfig, socket: &str) -> bool {
    let given = |path: &Option<String>| path.clone().filter(|path| !path.is_empty());
    let base = given(&pam.capture_socket_dir)
        .map(PathBuf::from)
        .or_else(|| {
            let notify = given(&pam.notify_socket).map(PathBuf::from)?;
            Some(notify.parent().unwrap_or(Path::new("/")).to_owned())
        });
    let Some(base) = base else {
        return true;
    };
    match (absolute(Path::new(socket)), absolute(&base)) {
        (Some(socket), Some(base)) => socket.starts_with(base),
        _ => false,
    }
}

/// When a process started, from the text of its `/proc/<pid>/stat`.
fn start_ticks(stat: &str) -> Option<i64> {
    // The command name is in parentheses and may hold anything, so fields are
    // counted from the last one: state is field 3, the start time field 22.
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_ascii_whitespace().nth(19)?.parse().ok()
}

/// Whether the login a capture session's id names still runs. A pid that was
/// given to another process since does not pass.
pub(super) fn login_alive(login: LoginIdentity) -> bool {
    std::fs::read(format!("/proc/{}/stat", login.pid))
        .is_ok_and(|stat| start_ticks(&String::from_utf8_lossy(&stat)) == Some(login.start_ticks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_is_due_once_output_pauses_or_has_gone_on() {
        let state = |pending_since, last_output_at, last_saved_at| State {
            pending_since,
            last_output_at,
            last_saved_at,
            ..State::default()
        };
        for (state, now, due) in [
            (state(None, 0.0, None), 9.0, false),
            (state(Some(5.0), 5.0, None), 5.1, false),
            (state(Some(5.0), 5.0, None), 5.25, true),
            // Output that never pauses.
            (state(Some(5.0), 5.9, None), 5.95, false),
            (state(Some(5.0), 6.0, None), 6.0, true),
            // Saved less than an interval ago.
            (state(Some(5.0), 5.0, Some(4.5)), 5.25, false),
            (state(Some(5.0), 5.0, Some(4.5)), 5.5, true),
        ] {
            assert_eq!(state.due(now), due, "{:?} {now}", state.pending_since);
        }
    }

    #[test]
    fn a_socket_must_lie_in_the_trusted_directory() {
        let pam = |dir: Option<&str>, notify: Option<&str>| PamConfig {
            capture_socket_dir: dir.map(str::to_owned),
            notify_socket: notify.map(str::to_owned),
            ..PamConfig::default()
        };
        let explicit = pam(Some("/run/cap"), Some("/run/other/notify.sock"));
        assert!(socket_confined(&explicit, "/run/cap/a.sock"));
        assert!(socket_confined(&explicit, "/run/cap/x/../a.sock"));
        for outside in [
            "/run/capture/a.sock",
            "/run/cap/../a.sock",
            "/etc/passwd",
            "/run/other/a",
            "",
        ] {
            assert!(!socket_confined(&explicit, outside), "{outside}");
        }
        let notify = pam(None, Some("/run/uterm/notify.sock"));
        assert!(socket_confined(&notify, "/run/uterm/a.sock"));
        assert!(!socket_confined(&notify, "/tmp/a.sock"));
        assert!(socket_confined(&pam(None, None), "/anywhere"));
    }

    #[test]
    fn a_start_time_is_read_past_any_command_name() {
        let after = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 20";
        for name in ["bash", "a) b (c", "x y"] {
            assert_eq!(
                start_ticks(&format!("77 ({name}) {after}")),
                Some(4242),
                "{name}"
            );
        }
        for broken in ["", "77 (bash", "77 (bash) S 1", "77 (bash) S a b"] {
            assert_eq!(start_ticks(broken), None, "{broken}");
        }
    }
}
