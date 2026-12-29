// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Capture sessions that outlive a restart of the server, and the read-only
//! previous sessions they leave once they end.
//!
//! A capture session is a login that still runs when the server stops: its
//! producer reconnects to the same socket, but the session's definition, its
//! owner and its screen lived only in this process. With
//! `session_persistence.persist_capture` each has a file, from which a
//! restart makes the session again while the login is alive. With
//! `previous_keep_days` a session that ends leaves its last screen and
//! scrollback for that many days.
//!
//! Only sessions PAM made are kept. The id of one names the login's process
//! by pid and start time (`pam-<user>-capture-<pid>-<start ticks>`), which
//! proves after a restart that the login is the same one.
//!
//! The files are `<state_dir>/live/<id>.json` and
//! `<state_dir>/previous/<id>.json`, mode 0600 in directories of mode 0700.
//! They hold the screen unredacted, since a redacted one painted back would
//! be another screen; whoever shows one to a reader redacts it. The format is
//! the Python server's, and both accept and refuse the same files.
//!
//! What keeps a running session's screen up to date, and what makes the
//! sessions again at startup, belong to the session registry; this module is
//! the store under them. Its calls block on the disk: from async code, use
//! `spawn_blocking`.

mod files;
mod record;
mod store;
#[cfg(test)]
mod tests;

pub use files::MAX_RECORD_BYTES;
pub use record::{
    login_identity, pam_user, CaptureRecord, LoginIdentity, RecordError, RecordKind, Summary,
    FORMAT_VERSION, REQUIRED_KEYS,
};
pub use store::{
    capture_state_from_config, CaptureStateError, CaptureStateStore, NotSaved, PreviousChanges,
    RestoredScreen, PREVIOUS_PER_OWNER, PRUNE_INTERVAL_S,
};

const LOGGER: &str = "uterm.capturestate";

fn warn(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).warn(message);
}

fn info(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).info(message);
}
