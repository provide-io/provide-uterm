// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which session a PAM login is.
//!
//! PAM names a login by the pid of the process that ran it, and pids are
//! reused. An id with a pid therefore also has that process's start time, or
//! something random where that cannot be read. The id is made once, when the
//! login opens, and kept for its close, when the process may be gone.

use std::time::Duration;

use indexmap::IndexMap;

use super::super::pam_events::tty_slug;
use crate::pty::{PamEvent, PamMode};

/// The most logins remembered. It only matters when closes go missing where
/// start times cannot be read.
const MAX_LOGINS: usize = 4096;
/// How long a login must have looked gone before it is forgotten: its close
/// may still be on the way.
const GONE_GRACE: Duration = Duration::from_secs(60);

/// What reads a process's start time.
pub(super) type StartTicks = fn(i64) -> Option<i64>;

/// When a process started, in clock ticks since boot; `None` where `/proc`
/// does not say.
pub(super) fn start_ticks(pid: i64) -> Option<i64> {
    if pid <= 0 {
        return None;
    }
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    ticks_in(&String::from_utf8_lossy(&stat))
}

/// Field 22 of a `stat` line. The command before it may itself hold spaces and
/// parentheses, but nothing after its last one does.
fn ticks_in(stat: &str) -> Option<i64> {
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(19)?.parse().ok()
}

fn instance_tag(pid: i64, start_ticks: StartTicks) -> String {
    if let Some(ticks) = start_ticks(pid) {
        return ticks.to_string();
    }
    let mut random = [0; 4];
    if getrandom::getrandom(&mut random).is_err() {
        // Without randomness the id can only be told apart by its pid.
        return "r".to_owned();
    }
    format!("r{}", hex::encode(random))
}

/// A new session id for the login of an event.
pub(super) fn session_id(event: &PamEvent, start_ticks: StartTicks) -> String {
    let PamEvent { username, pid, .. } = event;
    let kind = if event.mode == PamMode::Capture || event.capture_socket.is_some() {
        "capture"
    } else if event.tty.is_empty() {
        "tty"
    } else {
        // The id `/api/pam-events` gives the same login.
        return format!("pam-{username}-{}", tty_slug(&event.tty));
    };
    let tag = instance_tag(*pid, start_ticks);
    format!("pam-{username}-{kind}-{pid}-{tag}")
}

/// What a login's open and close have in common.
type Key = (String, i64);

fn key(event: &PamEvent) -> Key {
    (event.username.clone(), event.pid)
}

struct Login {
    session_id: String,
    /// When its process was first seen gone.
    gone_since: Option<Duration>,
}

/// The logins open now, oldest first.
pub(super) struct Logins {
    open: IndexMap<Key, Login>,
    pub(super) start_ticks: StartTicks,
}

impl Logins {
    pub(super) fn new(start_ticks: StartTicks) -> Self {
        Self {
            open: IndexMap::new(),
            start_ticks,
        }
    }

    /// Gives an opening login its id. `now` is on a clock that only goes
    /// forward.
    #[cfg(test)]
    fn open(&mut self, event: &PamEvent, now: Duration) -> String {
        let id = session_id(event, self.start_ticks);
        self.remember(event, &id, now);
        id
    }

    pub(super) fn remember(&mut self, event: &PamEvent, id: &str, now: Duration) {
        let login = Login {
            session_id: id.to_owned(),
            gone_since: None,
        };
        let key = key(event);
        self.open.shift_remove(&key);
        self.open.insert(key.clone(), login);
        self.prune(now, Some(&key));
    }

    /// The id of a closing login, which is forgotten.
    pub(super) fn close(&mut self, event: &PamEvent, now: Duration) -> String {
        let login = self.open.shift_remove(&key(event));
        self.prune(now, None);
        match login {
            Some(login) => login.session_id,
            // It opened before this server did.
            None => session_id(event, self.start_ticks),
        }
    }

    /// Whether the login still has this session.
    pub(super) fn is_open(&self, event: &PamEvent, session_id: &str) -> bool {
        let login = self.open.get(&key(event));
        login.is_some_and(|login| login.session_id == session_id)
    }

    fn prune(&mut self, now: Duration, keep: Option<&Key>) {
        let start_ticks = self.start_ticks;
        self.open.retain(|key, login| {
            if Some(key) == keep || !is_gone(key.1, &login.session_id, start_ticks) {
                login.gone_since = None;
                return true;
            }
            let since = *login.gone_since.get_or_insert(now);
            now.saturating_sub(since) < GONE_GRACE
        });
        // The newest is last, so it is never among those dropped.
        let excess = self.open.len().saturating_sub(MAX_LOGINS);
        self.open.drain(..excess);
    }
}

/// Whether the process an id names has provably ended. Only an id with a start
/// time can tell.
fn is_gone(pid: i64, session_id: &str, start_ticks: StartTicks) -> bool {
    let Some((rest, tag)) = session_id.rsplit_once('-') else {
        return false;
    };
    let names_process = rest.ends_with(&format!("-{pid}"))
        && !tag.is_empty()
        && tag.bytes().all(|byte| byte.is_ascii_digit());
    names_process && start_ticks(pid).map(|ticks| ticks.to_string()).as_deref() != Some(tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pty::parse_event;

    const START: Duration = Duration::from_secs(1000);

    fn event(username: &str, tty: &str, pid: i64) -> PamEvent {
        let line = serde_json::json!({
            "event": "open", "username": username, "tty": tty, "pid": pid,
        });
        parse_event(line.to_string().as_bytes()).unwrap()
    }

    /// Even pids run and started at ten times their pid; odd ones are gone.
    fn even(pid: i64) -> Option<i64> {
        (pid % 2 == 0).then_some(pid * 10)
    }

    #[test]
    fn a_start_time_is_read_after_the_last_parenthesis() {
        let rest = (3..=30).map(|n| n.to_string()).collect::<Vec<_>>();
        let stat = format!("42 (a ) b (c)) {}", rest.join(" "));
        assert_eq!(ticks_in(&stat), Some(22));
        for bad in ["", "42 (sh", "42 (sh) S 1", "42 (sh) "] {
            assert_eq!(ticks_in(bad), None, "{bad}");
        }
        assert_eq!(start_ticks(0), None);
        assert_eq!(start_ticks(-1), None);
    }

    #[test]
    fn ids_carry_the_process_unless_a_terminal_names_them() {
        assert_eq!(
            session_id(&event("ada", "/dev/pts/3", 4), even),
            "pam-ada-3"
        );
        assert_eq!(session_id(&event("ada", "", 4), even), "pam-ada-tty-4-40");
        let mut capture = event("ada", "pts/3", 4);
        capture.capture_socket = Some("/run/x.sock".to_owned());
        assert_eq!(session_id(&capture, even), "pam-ada-capture-4-40");
        let unknown = session_id(&event("ada", "", 5), even);
        let tag = unknown.strip_prefix("pam-ada-tty-5-r").unwrap();
        assert_eq!(tag.len(), 8);
        assert_ne!(unknown, session_id(&event("ada", "", 5), even));
    }

    #[test]
    fn a_close_finds_the_id_its_open_was_given() {
        let mut logins = Logins::new(even);
        let login = event("ada", "", 5);
        let id = logins.open(&login, START);
        assert!(logins.is_open(&login, &id));
        assert_eq!(logins.close(&login, START), id);
        assert!(!logins.is_open(&login, &id));
        assert_ne!(logins.close(&login, START), id);
    }

    #[test]
    fn a_login_whose_close_never_came_is_forgotten_after_a_grace() {
        let mut logins = Logins::new(even);
        let login = event("ada", "", 4);
        let id = logins.open(&login, START);
        logins.start_ticks = |_| None;
        logins.open(&event("bob", "pts/1", 8), START);
        assert!(logins.is_open(&login, &id));
        logins.open(&event("bob", "pts/1", 8), START + GONE_GRACE / 2);
        assert!(logins.is_open(&login, &id));
        logins.open(&event("bob", "pts/1", 8), START + GONE_GRACE);
        assert!(!logins.is_open(&login, &id));
    }

    #[test]
    fn the_oldest_logins_go_when_there_are_too_many() {
        let mut logins = Logins::new(|_| None);
        let total = i64::try_from(MAX_LOGINS).unwrap() + 3;
        for pid in 1..=total {
            logins.open(&event("ada", "pts/1", pid), START);
        }
        assert_eq!(logins.open.len(), MAX_LOGINS);
        assert!(!logins.open.contains_key(&("ada".to_owned(), 3)));
        assert!(logins.open.contains_key(&("ada".to_owned(), 4)));
    }
}
