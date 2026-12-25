// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The platform PTY connector: a local shell in a pseudo-terminal, a shell
//! observed through a capture socket, and the PAM login notifications that
//! announce one. Go package `pty`; reference `provide.uterm.pty`.
//!
//! - [`PtyConnector`] spawns and supervises a child in a PTY, optionally as
//!   another OS user ([`UidMap`]) after a PAM login ([`PamSession`]).
//! - [`CaptureConnector`] forks nothing: it renders what an injected capture
//!   library writes to a [`CaptureSocket`].
//! - [`PamNotifyListener`] receives `pam_uterm.so` open/close events.
//!
//! Parsing, validation and policy build everywhere; the parts that need a
//! Unix socket or a PTY are `cfg(unix)`. Two pieces are absent by design, as
//! in the Go port: there is no libpam binding, so the default
//! [`PamBackend`] refuses every login, and the C capture library is not
//! shipped, so `inject` creates the socket without preloading anything.
//! Peer credentials are read on Linux only, as in the reference.

mod captureframe;
// Only the Unix connectors read a configuration or build a frame.
#[cfg_attr(not(unix), allow(dead_code))]
mod config;
mod error;
#[cfg(unix)]
mod farend;
#[cfg_attr(not(unix), allow(dead_code))]
mod frame;
#[cfg(unix)]
mod input;
mod pam;
mod pamevent;
mod uidmap;
mod validate;

#[cfg(unix)]
mod capture;
#[cfg(unix)]
mod captureconnector;
#[cfg(unix)]
mod connector;
#[cfg(unix)]
mod environment;
#[cfg(unix)]
mod pamlistener;
#[cfg(unix)]
mod socketutil;
#[cfg(unix)]
mod spawn;

#[cfg(unix)]
#[cfg(test)]
mod tests;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use captureframe::{
    check_socket_mode, parse_geometry, parse_input_path, CaptureFrame, CaptureQueue, SocketMode,
    CHANNEL_CONNECT, CHANNEL_GEOMETRY, CHANNEL_INPUT, CHANNEL_STATS, CHANNEL_STDIN, CHANNEL_STDOUT,
    HEADER_SIZE, INPUT_MAX_LEN, MAX_FRAME_BYTES, MAX_QUEUE_BYTES, QUEUE_MAX_SIZE,
};
pub use config::ConfigError;
pub use error::PtyError;
#[cfg(unix)]
pub(crate) use farend::FarEnd;
pub use frame::{Frame, InputMode, TerminalSize};
pub use pam::{PamBackend, PamError, PamHandle, PamSession, StubPamBackend, DEFAULT_PAM_SERVICE};
pub use pamevent::{
    parse_event, read_events, PamEvent, PamEventKind, PamMode, NOTIFY_MAX_DISCARD, NOTIFY_MAX_LINE,
    NOTIFY_READ_TIMEOUT,
};
#[cfg(unix)]
pub use uidmap::SystemUsers;
pub use uidmap::{ResolveOpts, ResolvedUser, UidMap, UidMapError, UserDatabase, UserRecord};
pub use validate::{
    validate_args, validate_command, validate_env, validate_service_name, validate_socket_path,
    validate_username, ValidationError, MAX_ARGS, MAX_ARG_LEN, MAX_ENV_KEYS, MAX_ENV_VALUE_LEN,
    MAX_PATH_LEN, MAX_SERVICE_LEN, MAX_USERNAME_LEN,
};

#[cfg(unix)]
pub use capture::{CaptureSocket, MAX_CAPTURE_CONNECTIONS};
#[cfg(unix)]
pub use captureconnector::CaptureConnector;
#[cfg(unix)]
pub use connector::{PtyConnector, BUFFER_CAP};
#[cfg(unix)]
pub use pamlistener::{PamEventHandler, PamNotifyListener, MAX_NOTIFY_CONNECTIONS};

#[cfg(unix)]
pub(crate) use environment::{child_environment, Additions};

/// Held while a descriptor is made close-on-exec in a second step, as macOS
/// needs, and while a child is forked: one forked in between would inherit
/// another session's terminal.
#[cfg(unix)]
pub(crate) static FORK: Mutex<()> = Mutex::new(());

fn warn(message: &str) {
    provide_telemetry::get_logger(Some("uterm.pty")).warn(message);
}

/// Locks `mutex`. No critical section here can leave its data half-written,
/// so a poisoned lock is still good to use.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
