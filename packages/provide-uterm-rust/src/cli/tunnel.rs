// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm tunnel`: forwards a local TCP port through a tunnel server.

use std::net::Ipv4Addr;

use clap::Args;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::tunnelreg::{
    connect, open, port_display_name, share_line, unless_stopped, Registration, ServerArg,
    TokenArgs,
};
use super::{CliError, Console};
use crate::tunnelclient::{open_tcp_frame, serve_forward, FORWARD_LINGER};

const USER_AGENT: &str = "uterm-tunnel/1.0";

/// Arguments of `uterm tunnel`.
#[derive(Args)]
pub(super) struct TunnelArgs {
    /// local TCP port to tunnel
    #[arg(value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    #[command(flatten)]
    server: ServerArg,
    #[command(flatten)]
    token: TokenArgs,
    /// override display name (default: tcp:<port>)
    #[arg(long, value_name = "NAME")]
    display_name: Option<String>,
}

/// Listens on a loopback port.
pub(super) async fn bind_local(port: u16) -> Result<TcpListener, CliError> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|source| CliError::Listen {
            address: format!("{}:{port}", Ipv4Addr::LOCALHOST),
            source,
        })
}

/// Runs `uterm tunnel`.
pub(super) async fn run_tunnel(
    args: TunnelArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    // Before the tunnel exists: a port in use must not leave one behind.
    let listener = bind_local(args.port).await?;
    let port = args.port;
    let server = &args.server.server;
    let registration = Registration {
        server,
        tunnel_type: "tcp",
        display_name: port_display_name(args.display_name, "tcp", port),
        local_port: Some(port),
        token: args.token.read(),
        user_agent: USER_AGENT,
    };
    let connected = unless_stopped(shutdown, async {
        let info = registration.create().await?;
        let client = connect(server, &info).await?;
        Ok((info, client))
    });
    let Some((info, client)) = connected.await? else {
        return Ok(());
    };
    let served = async {
        open(&client, open_tcp_frame(port)).await?;
        // Only now is there a tunnel to announce.
        console.out(&format!(
            "Tunneling localhost:{port}...\n{}\nConnected. Press Ctrl+C to stop.\n",
            share_line(&info)
        ))?;
        Ok(serve_forward(listener, &client, FORWARD_LINGER, shutdown.cancelled()).await?)
    }
    .await;
    client.close().await;
    served
}
