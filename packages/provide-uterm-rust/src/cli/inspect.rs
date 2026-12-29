// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm inspect`: an HTTP reverse proxy whose traffic is seen, and can be
//! held, through a tunnel server.

use std::sync::Arc;

use clap::{Args, ValueEnum};
use tokio_util::sync::CancellationToken;

use super::console::printable;
use super::tunnel::bind_local;
use super::tunnelreg::{
    connect, open, port_display_name, share_line, unless_stopped, Registration, ServerArg,
    TokenArgs,
};
use super::{CliError, Console};
use crate::pycompat::float_repr;
use crate::tunnelclient::{
    open_http_frame, InspectSession, InterceptGate, LogSink, ProxyLimits, TunnelInfo,
};

const USER_AGENT: &str = "uterm-inspect/1.0";
/// What a request may be held for, in seconds.
const INTERCEPT_TIMEOUT_S: std::ops::RangeInclusive<f64> = 1.0..=86_400.0;

/// What becomes of a request nobody decided on.
#[derive(Clone, Copy, ValueEnum)]
enum TimeoutAction {
    Forward,
    Drop,
}

impl TimeoutAction {
    fn name(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Drop => "drop",
        }
    }
}

/// Arguments of `uterm inspect`.
#[derive(Args)]
pub(super) struct InspectArgs {
    /// local HTTP target port to inspect
    #[arg(value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    #[command(flatten)]
    server: ServerArg,
    /// local proxy listen port (0 = auto-assign)
    #[arg(long, value_name = "PORT", default_value_t = 0)]
    listen_port: u16,
    #[command(flatten)]
    token: TokenArgs,
    /// override display name (default: http:<port>)
    #[arg(long, value_name = "NAME")]
    display_name: Option<String>,
    /// enable HTTP request interception (pause before forwarding)
    #[arg(long)]
    intercept: bool,
    /// seconds to wait for browser action
    #[arg(long, value_name = "SECONDS", default_value = "30", value_parser = intercept_timeout)]
    intercept_timeout: f64,
    /// action on timeout
    #[arg(long, value_enum, default_value = "forward")]
    intercept_timeout_action: TimeoutAction,
}

fn intercept_timeout(text: &str) -> Result<f64, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|seconds| INTERCEPT_TIMEOUT_S.contains(seconds))
        .ok_or_else(|| {
            format!(
                "must be a number of seconds from {} to {}",
                INTERCEPT_TIMEOUT_S.start(),
                INTERCEPT_TIMEOUT_S.end()
            )
        })
}

/// The end of the line `Creating tunnel... ` began.
fn created(info: &TunnelInfo) -> String {
    if info.tunnel_id.is_empty() {
        "done\n".to_owned()
    } else {
        format!("done ({})\n", printable(&info.tunnel_id))
    }
}

/// What is printed once traffic is being inspected. `intercept` is the time a
/// request is held for, and what then becomes of it.
fn announcement(port: u16, info: &TunnelInfo, intercept: Option<(f64, &str)>) -> String {
    let intercept = intercept.map_or_else(String::new, |(timeout, action)| {
        let timeout = float_repr(timeout);
        format!("  Intercept: ON (timeout: {timeout}s, action: {action})\n")
    });
    format!(
        "Inspecting HTTP traffic on localhost:{port}\n{}{intercept}Press Ctrl+C to stop.\n\n",
        share_line(info)
    )
}

/// Runs `uterm inspect`.
pub(super) async fn run_inspect(
    args: InspectArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    // Before the tunnel exists: a port in use must not leave one behind.
    let listener = bind_local(args.listen_port).await?;
    let port = args.port;
    let server = &args.server.server;
    let action = args.intercept_timeout_action.name();
    console.out("Creating tunnel... ")?;
    let registration = Registration {
        server,
        tunnel_type: "http",
        display_name: port_display_name(args.display_name, "http", port),
        local_port: Some(port),
        token: args.token.read(),
        user_agent: USER_AGENT,
    };
    let connected = unless_stopped(shutdown, async {
        let info = match registration.create().await {
            Ok(info) => info,
            Err(error) => {
                console.out("\n")?;
                return Err(error);
            }
        };
        console.out(&created(&info))?;
        let client = connect(server, &info).await?;
        Ok((info, Arc::new(client)))
    });
    let Some((info, client)) = connected.await? else {
        return Ok(());
    };
    let served = async {
        open(&client, open_http_frame(port)).await?;
        let gate = Arc::new(InterceptGate::new(args.intercept_timeout, action));
        gate.set_enabled(args.intercept);
        let errors = console.clone();
        let log: LogSink = Arc::new(move |line: &str| errors.err(&format!("{line}\n")));
        let session = Arc::new(InspectSession::new(
            Arc::clone(&client),
            gate,
            port,
            ProxyLimits::default(),
            log,
        )?);
        session.broadcast_state().await;
        // Only now is there anything to announce.
        let intercept = args.intercept.then_some((args.intercept_timeout, action));
        console.out(&announcement(port, &info, intercept))?;
        // The reference never says which port it picked. On the error stream,
        // where the request log goes.
        let address = listener.local_addr()?;
        console.err(&format!("proxy listening on http://{address}\n"));
        Ok(session.serve(listener, shutdown.cancelled()).await?)
    }
    .await;
    client.close().await;
    served
}

#[cfg(test)]
mod tests {
    use super::{announcement, created, intercept_timeout};
    use crate::cli::testing::golden;
    use crate::cli::CliError;
    use crate::tunnelclient::{resolve_ws_endpoint, TunnelInfo};

    #[test]
    fn what_is_shown_is_what_the_reference_shows() {
        let golden = golden("inspect_golden.json");
        let cases = golden["cases"].as_array().expect("cases");
        assert_eq!(cases.len(), 14);
        for case in cases {
            let args = &case["args"];
            let info = TunnelInfo::parse(case["tunnel_info"].to_string().as_bytes()).expect("info");
            let mut shown = format!("Creating tunnel... {}", created(&info));
            if info.ws_endpoint.is_empty() {
                let error = CliError::MissingEndpoint;
                assert_eq!(case["stderr"], format!("error: {error}\n"));
                assert_eq!(case["exit_code"], error.exit_code());
            } else {
                let ran = &case["ran"]["inspect"];
                let intercept = ran["intercept"].as_bool().expect("bool").then(|| {
                    let action = ran["intercept_timeout_action"].as_str().expect("action");
                    (ran["intercept_timeout"].as_f64().expect("seconds"), action)
                });
                let port = args["port"].as_u64().expect("port");
                let port = u16::try_from(port).expect("port");
                shown.push_str(&announcement(port, &info, intercept));
                let server = args["server"].as_str().expect("server");
                assert_eq!(
                    ran["ws_endpoint"],
                    resolve_ws_endpoint(server, &info.ws_endpoint)
                );
            }
            assert_eq!(case["stdout"], shown, "{}", case["name"]);
        }
    }

    #[test]
    fn a_request_is_held_for_a_real_time() {
        assert_eq!(intercept_timeout(" 2.5 "), Ok(2.5));
        for text in ["nan", "inf", "-1", "0", "0.99", "86401", "", "soon"] {
            assert!(intercept_timeout(text).is_err(), "{text}");
        }
    }
}
