// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `uterm` command line. Go package `cli`; reference `provide.uterm.cli`.
//!
//! [`execute`] is a whole process run: it parses, runs one subcommand until it
//! ends or the process is asked to stop, and yields the exit code. [`run`] is
//! the same on the caller's runtime, stopped by the caller. Neither touches the
//! process streams: everything goes to the [`Console`] given.
//!
//! The recorder of hosted sessions ([`SessionRecorder`]) lives here too, as it
//! does in Go: the `server` command's session registry is what owns one.

mod audit;
mod auth;
mod console;
mod doctor;
mod gateway;
mod hosted;
mod inspect;
mod listen;
mod mcp_config;
mod open_browser;
#[cfg(unix)]
mod persistent;
mod proxy;
mod recording_writer;
mod root;
mod server;
mod session_recording;
mod session_recording_settle;
mod sessions;
#[cfg(unix)]
mod share;
mod ssh_key;
#[cfg(test)]
mod testing;
mod tunnel;
mod tunnelreg;
mod watch;
mod watchmodel;
#[cfg(unix)]
mod watchterm;
mod watchview;

pub use auth::{build_authenticator, AuthBuildError};
pub use console::Console;
pub use doctor::{
    check_dev_token_permissions_at, format_doctor_report, run_doctor_checks, CheckStatus,
    DoctorArgs, DoctorCheck,
};
pub use hosted::{wait_ready, HostedOptions, HostedServer};
pub use mcp_config::{build_mcp_config, McpConfigArgs, McpRole, DEFAULT_MCP_ROLE, DEFAULT_MCP_URL};
pub use open_browser::{request_login_ticket, validate_loopback_url, OpenArgs, DEFAULT_OPEN_URL};
pub(crate) use root::run_process;
pub use root::{command, execute, run};
pub use server::ServerArgs;
pub use session_recording::{RecorderError, SessionRecorder};
pub use sessions::{HostedSessions, SessionParts, WeakSessions, MAX_SESSIONS};
pub use watch::{extract_tunnel_id, resolve_watch_server, watch_ws_url};
pub use watchmodel::{parse_http_frames, Exchange, Key, Layout, WatchModel};
pub use watchview::render;

use crate::gateway::GatewayError;
use crate::tunnelclient::{ClientError, ForwardError, InspectError, RegisterError, TunnelEnded};

/// Why a command did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// The arguments are not usable together. Exit code 2.
    #[error("{0}")]
    Usage(String),
    /// The command ran and has already reported what it found.
    #[error("failed")]
    Reported,
    /// This build has no such command or setting.
    #[error("{0} is not available in this build")]
    NotAvailable(&'static str),
    /// Any other refusal.
    #[error("{0}")]
    Failed(String),
    /// The listener could not be opened, or failed.
    #[error("cannot listen on {address}: {source}")]
    Listen {
        /// Where.
        address: String,
        /// Why.
        source: std::io::Error,
    },
    /// The tunnel was not registered.
    #[error(transparent)]
    Register(#[from] RegisterError),
    /// The tunnel server named no endpoint.
    #[error("server response missing ws_endpoint")]
    MissingEndpoint,
    /// The tunnel connection failed.
    #[error(transparent)]
    Tunnel(#[from] ClientError),
    /// The tunnel was up, and has ended before a word was said through it.
    #[error(transparent)]
    Ended(#[from] TunnelEnded),
    /// The local listener of `uterm tunnel` failed.
    #[error(transparent)]
    Forward(#[from] ForwardError),
    /// The local proxy of `uterm inspect` failed.
    #[error(transparent)]
    Inspect(#[from] InspectError),
    /// A gateway refused its options or could not listen.
    #[error(transparent)]
    Gateway(#[from] GatewayError),
    /// The terminal could not be shared.
    #[cfg(unix)]
    #[error(transparent)]
    Pty(#[from] crate::tunnelclient::PtyError),
    /// Sharing the terminal ended in an error.
    #[cfg(unix)]
    #[error(transparent)]
    Share(#[from] crate::tunnelclient::ShareError),
    /// The output could not be written.
    #[error("cannot write output: {0}")]
    Output(#[from] std::io::Error),
}

impl CliError {
    /// The process exit code: 2 for a usage error, else 1.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => root::EXIT_USAGE,
            _ => root::EXIT_FAILURE,
        }
    }
}
