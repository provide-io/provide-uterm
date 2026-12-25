// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `serve` role: this crate's server on a port of the system's choice.

use std::io::Read;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::cmd::{line, DriverError};
use super::result::{Announcement, CAPABILITIES};
use super::LANGUAGE;
use crate::cli::{wait_ready, Console, HostedOptions, HostedServer};
use crate::serverauth::DEV_TOKEN_PATH_ENV;
use crate::serverconfig::{load_server_config, LoadOptions, Secret};

/// The auth mode when none is asked for.
pub(super) const DEFAULT_AUTH_MODE: &str = "dev_token";

/// How long the sessions have to come up. After that the server is announced
/// as it is: a harness that hangs says less than one that fails. Shorter than
/// any scenario gives a server to announce itself.
pub(super) const READY_TIMEOUT: Duration = Duration::from_secs(10);

/// How the server is to be.
#[derive(Debug, Clone, Default)]
pub struct ServeOptions {
    /// The auth mode, by default `dev_token`.
    pub auth_mode: Option<String>,
    /// A TOML configuration, by default the server's own defaults.
    pub config: Option<PathBuf>,
}

/// A directory of this run's own for the token `dev_token` mode writes: a
/// harness must not replace the one a developer is working with.
struct TokenDir(PathBuf);

impl TokenDir {
    fn new() -> std::io::Result<Self> {
        let name = format!("uterm-live-driver-{}", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn token(&self) -> PathBuf {
        self.0.join("dev_token")
    }
}

impl Drop for TokenDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Cancels `stop` when `input` ends, which is how the harness asks. The thread
/// is left behind if it never does: a read cannot be interrupted.
fn stop_at_end_of(mut input: impl Read + Send + 'static, stop: CancellationToken) {
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut input, &mut std::io::sink());
        stop.cancel();
    });
}

/// Starts the server, writes the one line that announces it, and serves until
/// `input` ends or `shutdown` is cancelled.
///
/// # Errors
///
/// When the server does not start or the line cannot be written.
pub async fn run_serve(
    options: &ServeOptions,
    input: impl Read + Send + 'static,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), DriverError> {
    let config = load_server_config(options.config.as_deref(), &LoadOptions::default())
        .map_err(|error| DriverError::Failed(error.to_string()))?;
    let mode = options.auth_mode.as_deref().map(str::trim);
    let mode = mode.filter(|mode| !mode.is_empty());
    let chosen = std::env::var_os(DEV_TOKEN_PATH_ENV).is_some_and(|path| !path.is_empty());
    let token_dir = if chosen { None } else { Some(TokenDir::new()?) };
    let server = HostedServer::start(
        config,
        HostedOptions {
            host: Some(Ipv4Addr::LOCALHOST.to_string()),
            port: Some(0),
            auth_mode: Some(mode.unwrap_or(DEFAULT_AUTH_MODE).to_owned()),
            dev_token_path: token_dir.as_ref().map(TokenDir::token),
            frontend_dir: None,
        },
    )
    .await?;
    let announcement = line(&Announcement {
        role: "server",
        language: LANGUAGE,
        base_url: &server.base_url(),
        token: server.token().map_or("", Secret::expose),
        capabilities: CAPABILITIES,
    })?;

    let stop = shutdown.child_token();
    stop_at_end_of(input, stop.clone());
    let sessions = server.sessions().clone();
    // Served first and announced after: the line means ready, and the sessions
    // attach themselves through the server.
    let announce = async {
        let ready = tokio::time::timeout(READY_TIMEOUT, wait_ready(&sessions));
        tokio::select! {
            _ = ready => {}
            () = stop.cancelled() => {}
        }
        let written = console.out(&announcement);
        if written.is_err() {
            stop.cancel();
        }
        written
    };
    let (served, announced) = tokio::join!(server.serve(stop.cancelled()), announce);
    announced?;
    Ok(served?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_directory_goes_with_the_run() {
        let dir = TokenDir::new().expect("a directory");
        let path = dir.0.clone();
        std::fs::write(dir.token(), "token").expect("written");
        drop(dir);
        assert!(!path.exists());
    }
}
