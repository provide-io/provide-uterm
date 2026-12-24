// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Default host/port constants for provide-uterm transports.
//!
//! Port of `provide.uterm.defaults.TerminalDefaults` and the Go `defaults`
//! package. Override at the call site rather than shadowing these values.

use std::ffi::OsString;
use std::path::PathBuf;

/// Default telnet host.
pub const TELNET_HOST: &str = "127.0.0.1";
/// Default telnet port.
pub const TELNET_PORT: u16 = 2102;
/// Default SSH port.
pub const SSH_PORT: u16 = 2222;
/// Default gateway telnet port.
pub const GATEWAY_TELNET_PORT: u16 = 2112;
/// Default gateway SSH port.
pub const GATEWAY_SSH_PORT: u16 = 2222;
/// Bind-all address for gateway/proxy listeners.
pub const BIND_ALL: &str = "0.0.0.0";
/// `uterm proxy` default HTTP listen port.
pub const PROXY_PORT: u16 = 8765;
/// `uterm proxy` default WebSocket path.
pub const PROXY_WS_PATH: &str = "/ws/terminal";
/// Interval in milliseconds between remote-receive polls in the
/// WS-to-transport proxy (`WsTerminalProxy._POLL_MS`).
pub const PROXY_POLL_MS: u64 = 50;
/// Server default bind host.
pub const SERVER_HOST: &str = "127.0.0.1";
/// Server default port.
pub const SERVER_PORT: u16 = 8780;
/// Default remote telnet port (connect-to).
pub const TELNET_REMOTE_PORT: u16 = 23;
/// Default remote SSH port (connect-to).
pub const SSH_REMOTE_PORT: u16 = 22;
/// WebSocket ping interval (seconds).
pub const WS_PING_INTERVAL: u64 = 20;
/// WebSocket ping response timeout (seconds).
pub const WS_PING_TIMEOUT: u64 = 20;
/// TCP/TLS/HTTP opening deadline (seconds).
pub const WS_OPEN_TIMEOUT: f64 = 10.0;
/// WebSocket close timeout (seconds).
pub const WS_CLOSE_TIMEOUT: u64 = 10;
/// Reconnect attempts before giving up.
pub const RECONNECT_MAX_RETRIES: u32 = 5;
/// Initial reconnect backoff (seconds).
pub const RECONNECT_BASE_BACKOFF_S: f64 = 0.5;
/// Ceiling for reconnect backoff (seconds).
pub const RECONNECT_MAX_BACKOFF_S: f64 = 30.0;
/// Window used to coalesce change-driven snapshot pushes (seconds).
pub const SNAPSHOT_PUSH_DEBOUNCE_S: f64 = 0.1;
/// Most characters a hub retains per terminal event.
pub const MAX_EVENT_DATA_CHARS: usize = 8192;
/// How long (seconds) a session's output must pause before its recording
/// takes the screen.
pub const RECORDED_SCREEN_SETTLE_S: f64 = 0.25;

/// Environment variable naming the user's home directory.
const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// Errors from resolving default paths.
#[derive(Debug, thiserror::Error)]
pub enum DefaultsError {
    /// The home directory variable is unset or empty.
    #[error("{0} is not defined")]
    NoHome(&'static str),
}

/// The default resume-token file path (`~/.uterm/session_token`).
///
/// # Errors
///
/// [`DefaultsError::NoHome`] if the home directory variable is unset or empty.
pub fn token_file() -> Result<PathBuf, DefaultsError> {
    token_file_in(std::env::var_os(HOME_VAR))
}

fn token_file_in(home: Option<OsString>) -> Result<PathBuf, DefaultsError> {
    let home = home
        .filter(|h| !h.is_empty())
        .ok_or(DefaultsError::NoHome(HOME_VAR))?;
    Ok(PathBuf::from(home).join(".uterm").join("session_token"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_values() {
        assert_eq!(
            (TELNET_HOST, BIND_ALL, PROXY_WS_PATH, SERVER_HOST),
            ("127.0.0.1", "0.0.0.0", "/ws/terminal", "127.0.0.1")
        );
        assert_eq!(
            [TELNET_PORT, SSH_PORT, GATEWAY_TELNET_PORT, GATEWAY_SSH_PORT],
            [2102, 2222, 2112, 2222]
        );
        assert_eq!(
            [PROXY_PORT, SERVER_PORT, TELNET_REMOTE_PORT, SSH_REMOTE_PORT],
            [8765, 8780, 23, 22]
        );
        assert_eq!(PROXY_POLL_MS, 50);
        assert_eq!(
            [WS_PING_INTERVAL, WS_PING_TIMEOUT, WS_CLOSE_TIMEOUT],
            [20, 20, 10]
        );
        assert_eq!(RECONNECT_MAX_RETRIES, 5);
        for (got, want) in [
            (RECONNECT_BASE_BACKOFF_S, 0.5),
            (RECORDED_SCREEN_SETTLE_S, 0.25),
            (RECONNECT_MAX_BACKOFF_S, 30.0),
            // Python-only constants (TerminalDefaults in defaults.py).
            (WS_OPEN_TIMEOUT, 10.0),
            (SNAPSHOT_PUSH_DEBOUNCE_S, 0.1),
        ] {
            assert!((got - want).abs() < f64::EPSILON, "{got} != {want}");
        }
        assert_eq!(MAX_EVENT_DATA_CHARS, 8192);
    }

    #[test]
    fn token_file_under_home() {
        let home = std::env::var_os(HOME_VAR).expect("home set in tests");
        let want = PathBuf::from(home).join(".uterm").join("session_token");
        assert_eq!(token_file().expect("token file"), want);
    }

    #[test]
    fn token_file_without_home() {
        assert!(token_file_in(None).is_err());
        assert!(token_file_in(Some(OsString::new())).is_err());
    }
}
