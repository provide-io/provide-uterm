// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm gateway`: lets people log in to a server with `ssh`.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use tokio_util::sync::CancellationToken;

use super::{CliError, Console};
use crate::defaults::{BIND_ALL, GATEWAY_SSH_PORT};
use crate::gateway::{GatewayKeys, SshGateway};
use crate::serverauth::gateway_pass::is_gateway_id;

const DEFAULT_ID: &str = "gateway";

/// Arguments of `uterm gateway`.
#[derive(Args)]
pub(super) struct GatewayArgs {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// make the gateway's two keys
    ///
    /// Make the key that signs the gateway's passes and its SSH host key. Never
    /// overwrites a file.
    Init {
        /// where the keys go
        #[arg(value_name = "DIR")]
        directory: PathBuf,
    },
    /// serve SSH in front of a server
    ///
    /// Let people in whose key is registered at the server, and open their
    /// sessions.
    Run(RunArgs),
}

#[derive(Args)]
struct RunArgs {
    /// the server; https, or http to this machine
    #[arg(long, value_name = "URL")]
    server: String,
    /// the id of this gateway in the server's configuration
    #[arg(long, value_name = "ID")]
    id: String,
    /// the directory made by 'init'
    #[arg(long, value_name = "DIR")]
    keys: PathBuf,
    /// the authority of the server's certificate, if private
    #[arg(long, value_name = "FILE")]
    ca: Option<PathBuf>,
    /// address to listen at
    #[arg(long, value_name = "ADDR", default_value = BIND_ALL)]
    bind: String,
    /// port to listen at
    #[arg(long, value_name = "PORT", default_value_t = GATEWAY_SSH_PORT)]
    port: u16,
}

fn failed(error: impl std::fmt::Display) -> CliError {
    CliError::Failed(error.to_string())
}

/// Runs `uterm gateway`.
pub(super) async fn run_gateway(
    args: GatewayArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    match args.action {
        Action::Init { directory } => init(&directory, console),
        Action::Run(args) => run(args, console, shutdown).await,
    }
}

/// Makes both keys, and says what the server and the clients have to know.
fn init(directory: &Path, console: &Console) -> Result<(), CliError> {
    let keys = GatewayKeys::create(directory).map_err(failed)?;
    let whole = std::path::absolute(directory)?;
    let name = whole.file_name().and_then(|name| name.to_str());
    let id = name.filter(|name| is_gateway_id(name));
    console.line(&format!(
        "The keys are in {directory}. Keep them where nobody else can read them.\n\n\
         Lines for the configuration of the server:\n\n\
         [[auth.gateways]]\nid = \"{id}\"\npublic_key = \"\"\"\n{public_key}\"\"\"\n\n\
         The fingerprint of the host key, for people who connect: {fingerprint}\n\
         The same for a known_hosts, after the name of the host:\n{line}",
        directory = directory.display(),
        id = id.unwrap_or(DEFAULT_ID),
        public_key = keys.public_pem().map_err(failed)?,
        fingerprint = keys.host_key_fingerprint(),
        line = keys.host_key_line().map_err(failed)?,
    ))?;
    Ok(())
}

/// Serves SSH until told to stop.
async fn run(
    args: RunArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let keys = GatewayKeys::load(&args.keys).map_err(failed)?;
    let host_key = keys.host_key_fingerprint();
    let gateway = SshGateway::new(&args.server, &args.id, keys, args.ca.as_deref());
    let gateway = gateway.map_err(failed)?;
    if !gateway.has_ssh_login().await {
        return Err(failed(format!("{} has no SSH login", gateway.server_url())));
    }
    let listener = gateway.listen(&args.bind, args.port).await?;
    console.line(&format!(
        "uterm gateway  ssh://{}:{}  ->  {}\nhost key  {host_key}",
        args.bind,
        listener.local_addr()?.port(),
        gateway.server_url(),
    ))?;
    Ok(gateway.serve(listener, shutdown.cancelled()).await?)
}
