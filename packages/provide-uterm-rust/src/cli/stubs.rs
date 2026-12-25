// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the command line needs and this module does not have: the `server`
//! command. `run_server` is the seam the hosted server is attached to.

use std::path::PathBuf;

use clap::Args;
use tokio_util::sync::CancellationToken;

use super::{CliError, Console};
use crate::defaults::token_file;

/// Arguments of `uterm server`. Each overrides the configuration when given.
#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerArgs {
    /// Path to a TOML config file
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Override the bind host
    #[arg(long, value_name = "HOST")]
    pub host: Option<String>,
    /// Override the bind port
    #[arg(long, value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,
    /// Serve the browser UI from this directory
    #[arg(long, value_name = "DIR")]
    pub frontend_dir: Option<PathBuf>,
}

/// SEAM: runs the hosted server until `shutdown` is cancelled. To be replaced
/// by the port of Go `cli/server.go`; until then it says so and fails.
// Reason: the replacement owns the arguments and awaits.
#[allow(clippy::unused_async, clippy::needless_pass_by_value)]
pub(super) async fn run_server(
    _args: ServerArgs,
    _console: &Console,
    _shutdown: &CancellationToken,
) -> Result<(), CliError> {
    Err(CliError::NotAvailable("server"))
}

/// The default of `--token-file`, or a relative path when there is no home
/// directory.
pub(super) fn token_file_default() -> String {
    token_file().map_or_else(
        |_| ".uterm/session_token".to_owned(),
        |path| path.to_string_lossy().into_owned(),
    )
}
