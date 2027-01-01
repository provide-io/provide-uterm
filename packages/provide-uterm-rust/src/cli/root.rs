// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The command tree, and running one command of it.

use std::ffi::OsString;

use clap::error::ErrorKind;
use clap::{CommandFactory as _, FromArgMatches as _, Parser, Subcommand};
use tokio_util::sync::CancellationToken;

use super::audit::AuditArgs;
use super::doctor::DoctorArgs;
use super::gateway::GatewayArgs;
use super::inspect::InspectArgs;
use super::listen::ListenArgs;
use super::mcp_config::McpConfigArgs;
use super::open_browser::OpenArgs;
use super::proxy::ProxyArgs;
use super::server::ServerArgs;
use super::ssh_key::SshKeyArgs;
use super::tunnel::TunnelArgs;
use super::watch::WatchArgs;
use super::{
    audit, doctor, gateway, inspect, listen, mcp_config, open_browser, proxy, server, ssh_key,
    tunnel, watch, CliError, Console,
};

/// The command ended as it should.
pub(super) const EXIT_OK: i32 = 0;
/// The command failed.
pub(super) const EXIT_FAILURE: i32 = 1;
/// The arguments were wrong, as `argparse` reports it.
pub(super) const EXIT_USAGE: i32 = 2;
/// Interrupted again while it was stopping: 128 + SIGINT.
const EXIT_INTERRUPTED: i32 = 130;

/// Bidirectional WebSocket terminal proxy for BBS/telnet servers.
#[derive(Parser)]
#[command(
    name = "uterm",
    version = concat!(env!("CARGO_PKG_VERSION"), " (Rust)"),
    infer_long_args = true,
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// browser WS -> remote telnet/SSH (start a WS server)
    ///
    /// Accept browser WebSocket connections and proxy them to a remote
    /// telnet/SSH host.
    Proxy(ProxyArgs),
    /// telnet/SSH client -> remote WS server (start a TCP/SSH listener)
    ///
    /// Accept traditional telnet and/or SSH clients and proxy them to a remote
    /// WebSocket terminal server.
    Listen(ListenArgs),
    /// share a terminal session via tunnel server
    ///
    /// Spawn a PTY (or attach to current TTY) and share via a remote tunnel.
    #[cfg(unix)]
    Share(super::share::ShareArgs),
    /// forward a local TCP port via tunnel server
    ///
    /// Forward a local TCP port through a remote tunnel server.
    Tunnel(TunnelArgs),
    /// HTTP reverse proxy with traffic inspection via tunnel server
    ///
    /// Forward HTTP traffic to a local port through a remote tunnel server with
    /// structured inspection.
    Inspect(InspectArgs),
    /// TUI HTTP traffic viewer for tunnel sessions
    ///
    /// Connect to an existing tunnel and watch HTTP traffic in a terminal UI.
    Watch(WatchArgs),
    /// verify a tamper-evident WORM audit log
    ///
    /// Verify the integrity of a hash-chained append-only audit log.
    Audit(AuditArgs),
    /// run the reference hosted terminal server
    ///
    /// Run the provide-uterm reference server.
    Server(ServerArgs),
    /// let people log in to a server with ssh
    ///
    /// Make the keys of an SSH gateway, or run one in front of a server.
    Gateway(GatewayArgs),
    /// the keys you log in with through an SSH gateway
    ///
    /// Register, list and remove the public keys that open your sessions.
    SshKey(SshKeyArgs),
    /// check environment, frontend assets, port availability, and token permissions
    ///
    /// Run environment and installation diagnostics for provide-uterm.
    Doctor(DoctorArgs),
    /// print copy-pasteable mcpServers JSON for Claude Desktop / Cursor / Antigravity
    ///
    /// Print an mcpServers JSON snippet configured for uterm-mcp.
    #[command(name = "mcp-config")]
    McpConfig(McpConfigArgs),
    /// open the local /app/ UI in your browser using a one-time loopback ticket
    ///
    /// Mint a one-time loopback login ticket and open /app/ in the default browser.
    Open(OpenArgs),
    /// run a persistent terminal worker
    #[cfg(unix)]
    Worker(super::persistent::WorkerArgs),
    /// attach to a local terminal worker
    #[cfg(unix)]
    Attach(super::persistent::AttachArgs),
}

/// The command tree, for whoever generates completions or documentation.
#[must_use]
pub fn command() -> clap::Command {
    Cli::command()
}

async fn dispatch(
    command: Command,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    match command {
        Command::Proxy(args) => proxy::run_proxy(args, console, shutdown).await,
        Command::Listen(args) => listen::run_listen(args, console, shutdown).await,
        #[cfg(unix)]
        Command::Share(args) => super::share::run_share(args, console, shutdown).await,
        Command::Tunnel(args) => tunnel::run_tunnel(args, console, shutdown).await,
        Command::Inspect(args) => inspect::run_inspect(args, console, shutdown).await,
        Command::Watch(args) => watch::run_watch(args, console, shutdown).await,
        Command::Audit(args) => audit::run_audit(args, console).await,
        Command::Server(args) => server::run_server(args, console, shutdown).await,
        Command::Gateway(args) => gateway::run_gateway(args, console, shutdown).await,
        Command::SshKey(args) => ssh_key::run_ssh_key(args, console, shutdown).await,
        Command::Doctor(args) => doctor::run_doctor(&args, console),
        Command::McpConfig(args) => mcp_config::run_mcp_config(&args, console),
        #[cfg(unix)]
        Command::Worker(args) => super::persistent::worker(args, shutdown.clone()).await,
        #[cfg(unix)]
        Command::Attach(args) => super::persistent::local(args, console, shutdown.clone()).await,
        Command::Open(args) => open_browser::run_open(args, console).await,
    }
}

/// Runs `args`, the program name first, until the command ends or `shutdown` is
/// cancelled, and returns the exit code: 0, 1 for a failure, 2 for a usage
/// error.
pub async fn run<I, T>(args: I, console: &Console, shutdown: &CancellationToken) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let parsed = command()
        .try_get_matches_from(args)
        .and_then(|matches| Cli::from_arg_matches(&matches));
    let cli = match parsed {
        Ok(cli) => cli,
        Err(error) => {
            let text = error.render().to_string();
            return match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    console.out(&text).map_or(EXIT_FAILURE, |()| EXIT_OK)
                }
                _ => {
                    console.err(&text);
                    EXIT_USAGE
                }
            };
        }
    };
    match dispatch(cli.command, console, shutdown).await {
        Ok(()) => EXIT_OK,
        Err(CliError::Reported) => EXIT_FAILURE,
        Err(error) => {
            console.err(&format!("error: {error}\n"));
            error.exit_code()
        }
    }
}

/// Resolves when the process is asked to stop.
#[cfg(unix)]
async fn stop_signals(shutdown: &CancellationToken) -> std::io::Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    for _ in 0..2 {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        // The first asks the command to stop, the second does not wait for it.
        shutdown.cancel();
    }
    Ok(())
}

#[cfg(not(unix))]
async fn stop_signals(shutdown: &CancellationToken) -> std::io::Result<()> {
    tokio::signal::ctrl_c().await?;
    shutdown.cancel();
    tokio::signal::ctrl_c().await
}

/// Runs `command` on a runtime of its own. An interrupt or a termination signal
/// cancels the token it is given; a second one does not wait for it.
pub(crate) fn run_process(
    console: &Console,
    command: impl AsyncFnOnce(&CancellationToken) -> i32,
) -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            console.err(&format!("error: cannot start: {error}\n"));
            return EXIT_FAILURE;
        }
    };
    let shutdown = CancellationToken::new();
    let code = runtime.block_on(async {
        let signals = async {
            if let Err(error) = stop_signals(&shutdown).await {
                console.err(&format!("warning: cannot handle signals: {error}\n"));
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            code = command(&shutdown) => code,
            () = signals => EXIT_INTERRUPTED,
        }
    });
    // A read of the terminal cannot be cancelled and must not hold the exit.
    runtime.shutdown_background();
    code
}

/// [`run`] as a whole process, stopped by an interrupt or a termination signal.
/// A second signal does not wait for the command.
#[must_use]
pub fn execute<I, T>(args: I, console: &Console) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    run_process(console, async |shutdown| run(args, console, shutdown).await)
}
