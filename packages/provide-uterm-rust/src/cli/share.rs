// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm share`: shares a terminal through a tunnel server.

use std::io::IsTerminal as _;

use clap::Args;
use tokio_util::sync::CancellationToken;

use super::console::printable;
use super::tunnelreg::{connect, how_long, unless_stopped, Registration, ServerArg, TokenArgs};
use super::{CliError, Console};
use crate::tunnelclient::{
    bridge_share, share_display_name, PtyError, PtySource, SpawnedPty, TtyProxy, TunnelInfo,
};

const USER_AGENT: &str = "uterm-share/1.0";

/// Arguments of `uterm share`.
#[derive(Args)]
pub(super) struct ShareArgs {
    /// command to run (default: $SHELL)
    #[arg(value_name = "CMD")]
    cmd: Vec<String>,
    #[command(flatten)]
    server: ServerArg,
    #[command(flatten)]
    token: TokenArgs,
    /// attach to current TTY instead of spawning a new PTY
    #[arg(long)]
    attach: bool,
    /// override display name (default: user@hostname)
    #[arg(
        long,
        value_name = "NAME",
        default_value = "",
        hide_default_value = true
    )]
    display_name: String,
}

/// What is printed once the terminal is being shared.
fn announcement(info: &TunnelInfo) -> String {
    format!(
        "Sharing terminal session...\n  View:    {}\n  Control: {}\n{}\n\
         Connected. Press Ctrl+C to stop sharing.\n",
        printable(&info.share_url),
        printable(&info.control_url),
        how_long(info),
    )
}

/// Runs `uterm share`.
pub(super) async fn run_share(
    args: ShareArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    if args.attach && !args.cmd.is_empty() {
        return Err(CliError::Usage(
            "--attach shares this terminal and takes no command".to_owned(),
        ));
    }
    // Before the tunnel exists: without a terminal there is nothing to share.
    if args.attach && !std::io::stdin().is_terminal() {
        return Err(PtyError::NotATty.into());
    }
    let registration = Registration {
        server: &args.server.server,
        tunnel_type: "terminal",
        display_name: share_display_name(&args.display_name),
        local_port: None,
        token: args.token.read(),
        user_agent: USER_AGENT,
    };
    let connected = unless_stopped(shutdown, async {
        let info = registration.create().await?;
        let client = connect(&args.server.server, &info).await?;
        Ok((info, client))
    });
    let Some((info, client)) = connected.await? else {
        return Ok(());
    };
    let shared = async {
        let source: Box<dyn PtySource> = if args.attach {
            let tty = TtyProxy::new()?;
            // While the terminal still ends its lines itself.
            console.out(&announcement(&info))?;
            tty.start()?;
            Box::new(tty)
        } else {
            let pty = SpawnedPty::spawn(&args.cmd)?;
            console.out(&announcement(&info))?;
            Box::new(pty)
        };
        let bridged = bridge_share(&client, source.as_ref(), shutdown.cancelled()).await;
        source.close()?;
        Ok(bridged?)
    }
    .await;
    client.close().await;
    shared
}

#[cfg(test)]
mod tests {
    use super::announcement;
    use crate::cli::testing::golden;
    use crate::tunnelclient::{resolve_ws_endpoint, TunnelInfo};

    #[test]
    fn what_is_shown_is_what_the_reference_shows() {
        let golden = golden("share_golden.json");
        let runs = golden["commands"].as_array().expect("runs");
        assert_eq!(runs.len(), 11);
        for run in runs {
            let info = TunnelInfo::parse(run["tunnel_info"].to_string().as_bytes()).expect("info");
            if run["exit_code"].is_null() {
                assert_eq!(announcement(&info), run["stdout"], "{}", run["name"]);
                let server = run["server"].as_str().expect("server");
                assert_eq!(
                    run["ran"]["ws_endpoint"],
                    resolve_ws_endpoint(server, &info.ws_endpoint)
                );
            } else {
                assert!(info.ws_endpoint.is_empty(), "{}", run["name"]);
                let error = crate::cli::CliError::MissingEndpoint;
                assert_eq!(run["stderr"], format!("error: {error}\n"));
                assert_eq!(run["exit_code"], error.exit_code());
            }
        }
    }

    #[test]
    fn a_server_cannot_write_to_the_terminal_through_its_urls() {
        let info = TunnelInfo::parse(br#"{"share_url": "\u001b]0;x\u0007"}"#).expect("info");
        assert!(!announcement(&info).contains(['\u{1b}', '\u{7}']));
    }
}
