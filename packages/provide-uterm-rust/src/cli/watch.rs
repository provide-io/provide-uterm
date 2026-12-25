// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm watch`: a terminal view of a tunnel's HTTP traffic.

use std::sync::LazyLock;

use clap::Args;
use regex::Regex;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::tunnelreg::TokenArgs;
use super::watchmodel::Layout;
use super::{CliError, Console};

/// Arguments of `uterm watch`.
#[derive(Args)]
pub(super) struct WatchArgs {
    /// tunnel ID or URL
    #[arg(value_name = "TUNNEL")]
    pub(super) tunnel: String,
    /// tunnel server URL
    #[arg(long, short, value_name = "URL")]
    pub(super) server: Option<String>,
    /// initial layout mode
    #[arg(long, value_enum, default_value = "horizontal")]
    pub(super) layout: Layout,
    #[command(flatten)]
    pub(super) token: TokenArgs,
}

/// What a tunnel's page is found under. `None` only if the pattern were wrong.
static TUNNEL_PATH: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"/(?:app/(?:inspect|session|operator)/|s/)([a-zA-Z0-9_-]+)").ok());

/// The tunnel ID in a link to one of its pages; anything else is taken for an
/// ID as it is.
#[must_use]
pub fn extract_tunnel_id(value: &str) -> &str {
    if !value.contains("://") {
        return value;
    }
    let base = value.split('?').next().unwrap_or_default();
    TUNNEL_PATH
        .as_ref()
        .and_then(|pattern| pattern.captures(base)?.get(1))
        .map_or(value, |id| id.as_str())
}

/// The server: the one given, else the one a link points to.
#[must_use]
pub fn resolve_watch_server(tunnel: &str, server: Option<&str>) -> Option<String> {
    if let Some(server) = server.filter(|server| !server.is_empty()) {
        return Some(server.to_owned());
    }
    // A bare ID is not a URL, relative or otherwise.
    let link = Url::parse(tunnel).ok().filter(Url::has_host)?;
    let port = link.port().map_or_else(String::new, |p| format!(":{p}"));
    Some(format!("{}://{}{port}", link.scheme(), link.host_str()?))
}

/// The WebSocket a browser would watch the tunnel on.
#[must_use]
pub fn watch_ws_url(server: &str, tunnel_id: &str) -> String {
    let base = server.trim_end_matches('/');
    let base = [("http://", "ws://"), ("https://", "wss://")]
        .iter()
        .find_map(|(from, to)| Some(format!("{to}{}", base.strip_prefix(from)?)))
        .unwrap_or_else(|| base.to_owned());
    format!("{base}/ws/browser/{tunnel_id}/term")
}

/// What `args` ask to watch: the tunnel's ID and its WebSocket.
fn target(args: &WatchArgs) -> Result<(String, String), CliError> {
    let server = resolve_watch_server(&args.tunnel, args.server.as_deref()).ok_or_else(|| {
        CliError::Failed("--server is required when passing a bare tunnel ID".to_owned())
    })?;
    let id = extract_tunnel_id(&args.tunnel);
    // It becomes part of a URL's path.
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    if id.is_empty() || !id.bytes().all(plain) {
        return Err(CliError::Failed("no tunnel ID in TUNNEL".to_owned()));
    }
    Ok((id.to_owned(), watch_ws_url(&server, id)))
}

/// Runs `uterm watch`.
#[cfg(unix)]
pub(super) async fn run_watch(
    args: WatchArgs,
    _console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let (id, url) = target(&args)?;
    super::watchterm::watch(id, &url, args.layout, &args.token.read(), shutdown).await
}

/// `uterm watch` draws on a Unix terminal only.
// Reason: the signature is the Unix one's.
#[cfg(not(unix))]
#[allow(clippy::unused_async)]
pub(super) async fn run_watch(
    args: WatchArgs,
    _console: &Console,
    _shutdown: &CancellationToken,
) -> Result<(), CliError> {
    target(&args)?;
    Err(CliError::NotAvailable("watch"))
}

#[cfg(test)]
mod tests {
    use super::{extract_tunnel_id, resolve_watch_server, watch_ws_url};
    use crate::cli::testing::golden;

    #[test]
    fn a_tunnel_is_found_where_the_reference_finds_it() {
        let golden = golden("watch_golden.json");
        let cases = golden["extracted"].as_array().expect("cases");
        assert_eq!(cases.len(), 24);
        for case in cases {
            let value = case["value"].as_str().expect("value");
            assert_eq!(case["id"], extract_tunnel_id(value), "{}", case["name"]);
        }
    }

    #[test]
    fn a_link_names_its_server_and_an_identifier_does_not() {
        for (tunnel, server, want) in [
            (
                "https://h.example/app/inspect/t",
                None,
                Some("https://h.example"),
            ),
            (
                "https://h.example:8443/s/t?x=1",
                Some(""),
                Some("https://h.example:8443"),
            ),
            ("http://u:p@[::1]:9/s/t", None, Some("http://[::1]:9")),
            ("t", Some("https://x"), Some("https://x")),
            ("t", None, None),
            ("mailto:x", None, None),
            ("", None, None),
        ] {
            let got = resolve_watch_server(tunnel, server);
            assert_eq!(got.as_deref(), want, "{tunnel}");
        }
    }

    #[test]
    fn the_socket_is_beside_the_server() {
        for (server, want) in [
            ("https://h.example/", "wss://h.example/ws/browser/t/term"),
            ("http://h:8080", "ws://h:8080/ws/browser/t/term"),
            ("wss://h", "wss://h/ws/browser/t/term"),
            ("https://h/http://x", "wss://h/http://x/ws/browser/t/term"),
        ] {
            assert_eq!(watch_ws_url(server, "t"), want);
        }
    }
}
