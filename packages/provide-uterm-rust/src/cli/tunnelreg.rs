// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the tunnel commands share: their options and the registration.

use std::future::Future;

use clap::Args;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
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

/// Says the first word through the tunnel, `frame`.
pub(super) async fn open(client: &Client, frame: Vec<u8>) -> Result<(), CliError> {
    match client.send_raw(frame).await {
        Ok(()) => Ok(()),
        // It ends like any other, only sooner.
        Err(_) => Err(client.ended().await.into()),
    }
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
        let link = printable(&info.share_url);
        format!("  Share: {link}\n{}", how_long(info))
    }
}

/// The line that says until when the links of a tunnel let somebody in, if the
/// server has said it.
pub(super) fn how_long(info: &TunnelInfo) -> String {
    let ends = info
        .expires_at
        .map(|ends| ends_line(ends, TimeZone::system()));
    ends.unwrap_or_default()
}

/// Nothing for what is no time on this machine: that is not worth failing over.
fn ends_line(seconds: f64, zone: TimeZone) -> String {
    let since = SignedDuration::try_from_secs_f64(seconds);
    let Ok(until) = since.and_then(Timestamp::from_duration) else {
        return String::new();
    };
    let until = until.to_zoned_datetime(zone);
    let until = until.strftime("%Y-%m-%d %H:%M %Z");
    format!("  Whoever opens a link may stay until {until}.\n")
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::{ends_line, how_long, share_line};
    use crate::tunnelclient::TunnelInfo;

    #[test]
    fn it_is_told_until_when_the_links_are_good() {
        let zone = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").expect("a zone");
        assert_eq!(
            ends_line(1_800_000_000.5, zone.clone()),
            "  Whoever opens a link may stay until 2027-01-15 03:00 EST.\n"
        );
        for none in [f64::NAN, f64::INFINITY, 1e300, -1e300] {
            assert_eq!(ends_line(none, zone.clone()), "");
        }
        for silent in ["null", "\"soon\"", "true", "1e300"] {
            let info = format!("{{\"share_url\": \"u\", \"expires_at\": {silent}}}");
            let info = TunnelInfo::parse(info.as_bytes()).expect("info");
            assert_eq!(how_long(&info), "", "{silent}");
            assert_eq!(share_line(&info), "  Share: u\n");
        }
    }
}
