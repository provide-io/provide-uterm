// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm server`: the hosted server from the command line. Go
//! `cli/server.go`; reference `server/cli.py`.

use std::path::PathBuf;

use clap::Args;
use tokio_util::sync::CancellationToken;

use super::console::printable;
use super::hosted::{HostedOptions, HostedServer};
use super::{CliError, Console};
use crate::serverauth::{dev_token_path, DevIdpOptions};
use crate::serverconfig::{load_server_config, LoadOptions};

/// Arguments of `uterm server`. Each overrides the configuration when given.
#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerArgs {
    /// Path to a TOML config file
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Override the bind host
    #[arg(long, value_name = "HOST")]
    pub host: Option<String>,
    /// Override the bind port; 0 picks a free one
    #[arg(long, value_name = "PORT")]
    pub port: Option<u16>,
    /// Serve the browser UI from this directory
    #[arg(long, value_name = "DIR")]
    pub frontend_dir: Option<PathBuf>,
}

/// Runs the hosted server until `shutdown` is cancelled.
pub(super) async fn run_server(
    args: ServerArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let config = load_server_config(args.config.as_deref(), &LoadOptions::default())
        .map_err(|error| CliError::Failed(error.to_string()))?;
    let options = HostedOptions {
        host: args.host.filter(|host| !host.is_empty()),
        port: args.port,
        frontend_dir: args.frontend_dir,
        ..HostedOptions::default()
    };
    let server = HostedServer::start(config, options).await?;
    // Not on standard output, which is for what a command was asked for.
    console.err(&format!(
        "uterm server listening on {}\n",
        printable(&server.base_url())
    ));
    if server.token().is_some() {
        // Never the token itself: this output ends up in logs.
        if let Some(path) = dev_token_path(DevIdpOptions::default().token_path.as_deref()) {
            let path = path.display().to_string();
            console.err(&format!("development token in {}\n", printable(&path)));
        }
    }
    server.serve(shutdown.cancelled()).await
}
