// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the tunnel commands share: their options and the registration.

use std::future::Future;

use clap::Args;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use super::console::printable;
use super::CliError;
use crate::defaults::token_file;
use crate::tunnelclient::{
    create_tunnel, read_tunnel_token, resolve_ws_endpoint, Client, TunnelInfo,
};

/// The default of `--token-file`, or a relative path when there is no home
/// directory.
pub(super) fn token_file_default() -> String {
    token_file().map_or_else(
        |_| ".uterm/session_token".to_owned(),
        |path| path.to_string_lossy().into_owned(),
    )
}

/// The bearer token of a tunnel server. No `Debug`: it holds the token.
#[derive(Args)]
pub(super) struct TokenArgs {
    /// bearer token for API auth
    #[arg(
        long,
        value_name = "TOKEN",
        default_value = "",
        hide_default_value = true
    )]
    pub(super) token: String,
    /// path to token file
    #[arg(long, value_name = "FILE", help = token_file_help())]
    pub(super) token_file: Option<String>,
}

fn token_file_help() -> String {
    format!("path to token file [default: {}]", token_file_default())
}

impl TokenArgs {
    /// The token given, else what the token file holds, else empty.
    pub(super) fn read(&self) -> String {
        self.read_or(&token_file_default())
    }

    /// As [`read`](Self::read), with another file for when none is given.
    pub(super) fn read_or(&self, default_file: &str) -> String {
        let file = self.token_file.as_deref().unwrap_or(default_file);
        read_tunnel_token(&self.token, file)
    }

    /// Whether the user said which token to send.
    pub(super) fn is_given(&self) -> bool {
        !self.token.is_empty()
            || self
                .token_file
                .as_deref()
                .is_some_and(|file| !file.is_empty())
    }
}

/// Where the tunnel is registered.
#[derive(Args)]
pub(super) struct ServerArg {
    /// CF worker / tunnel server URL
    #[arg(long, short, value_name = "URL")]
    pub(super) server: String,
}

/// A tunnel to register.
pub(super) struct Registration<'a> {
    pub(super) server: &'a str,
    pub(super) tunnel_type: &'static str,
    pub(super) display_name: String,
    /// The forwarded port, if it is one that is.
    pub(super) local_port: Option<u16>,
    pub(super) token: String,
    pub(super) user_agent: &'static str,
}

impl Registration<'_> {
    /// Asks the server for the tunnel.
    pub(super) async fn create(&self) -> Result<TunnelInfo, CliError> {
        let mut body: Map<String, Value> = Map::from_iter([
            ("tunnel_type".to_owned(), self.tunnel_type.into()),
            ("display_name".to_owned(), self.display_name.clone().into()),
        ]);
        if let Some(port) = self.local_port {
            body.insert("local_port".to_owned(), port.into());
        }
        Ok(create_tunnel(self.server, &body, &self.token, self.user_agent).await?)
    }
}

/// Connects to the endpoint the server answered with.
pub(super) async fn connect(server: &str, info: &TunnelInfo) -> Result<Client, CliError> {
    if info.ws_endpoint.is_empty() {
        return Err(CliError::MissingEndpoint);
    }
    let client = Client::new(
        &resolve_ws_endpoint(server, &info.ws_endpoint),
        &info.worker_token,
    )?;
    client.connect().await?;
    Ok(client)
}

/// `work`, or `None` once `shutdown` is cancelled. For what comes before there
/// is a tunnel: one that is up is taken down in order, not dropped.
pub(super) async fn unless_stopped<T>(
    shutdown: &CancellationToken,
    work: impl Future<Output = Result<T, CliError>>,
) -> Result<Option<T>, CliError> {
    tokio::select! {
        done = work => done.map(Some),
        () = shutdown.cancelled() => Ok(None),
    }
}

/// `--display-name`, or `<kind>:<port>`.
pub(super) fn port_display_name(given: Option<String>, kind: &str, port: u16) -> String {
    given
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("{kind}:{port}"))
}

/// The line naming where the tunnel is seen, or nothing.
pub(super) fn share_line(info: &TunnelInfo) -> String {
    if info.share_url.is_empty() {
        String::new()
    } else {
        format!("  Share: {}\n", printable(&info.share_url))
    }
}
