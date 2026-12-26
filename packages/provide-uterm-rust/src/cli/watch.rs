// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm watch`: a terminal view of a tunnel's HTTP traffic.

use std::sync::LazyLock;

use clap::Args;
use regex::Regex;
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

#[cfg(unix)]
use super::tunnelreg::token_file_default;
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
    /// Maximum bytes in an inbound WebSocket message, including fragments.
    #[arg(long, default_value_t = crate::client::DEFAULT_WS_MESSAGE_BYTES, value_parser = message_limit)]
    pub(super) max_message_bytes: usize,
    #[command(flatten)]
    pub(super) token: TokenArgs,
}

fn message_limit(value: &str) -> Result<usize, String> {
    let max = crate::client::MAX_WS_MESSAGE_BYTES;
    value
        .parse::<usize>()
        .ok()
        .filter(|limit| (1..=max).contains(limit))
        .ok_or_else(|| format!("expected an integer between 1 and {max}"))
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

/// Whether `tunnel` is a link to this very machine.
fn is_local(tunnel: &str) -> bool {
    match Url::parse(tunnel).as_ref().map(Url::host) {
        Ok(Some(Host::Domain(name))) => name == "localhost",
        Ok(Some(Host::Ipv4(ip))) => ip.is_loopback(),
        Ok(Some(Host::Ipv6(ip))) => ip.is_loopback(),
        Ok(None) | Err(_) => false,
    }
}

/// The token to send, if any. A link may be anybody's: the host it names gets
/// the user's own token, which is in `default_file`, only when the user says so.
fn token(args: &WatchArgs, default_file: &str) -> String {
    let named = args.server.as_ref().is_some_and(|url| !url.is_empty());
    if named || args.token.is_given() || is_local(&args.tunnel) {
        args.token.read_or(default_file)
    } else {
        String::new()
    }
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
    let token = token(&args, &token_file_default());
    super::watchterm::watch(
        id,
        &url,
        args.layout,
        &token,
        args.max_message_bytes,
        shutdown,
    )
    .await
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
    use clap::Parser;
    use tokio_tungstenite::tungstenite::http::Uri;

    use super::{extract_tunnel_id, resolve_watch_server, target, token, watch_ws_url, WatchArgs};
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

    #[derive(Parser)]
    struct Command {
        #[command(flatten)]
        watch: WatchArgs,
    }

    #[test]
    fn watch_and_control_message_limits() {
        let golden = golden("tunnelclient_golden.json");
        let rows = golden["message_limits"].as_array().expect("limits");
        assert_eq!(rows.len(), 5);
        assert_eq!(crate::client::DEFAULT_WS_MESSAGE_BYTES, 1 << 20);
        let defaults = Command::try_parse_from(["watch", "t"]).expect("defaults");
        assert_eq!(defaults.watch.max_message_bytes, 1 << 20);
        for row in rows {
            let count = row["bytes"].to_string();
            let parsed = Command::try_parse_from(["watch", "t", "--max-message-bytes", &count]);
            assert_eq!(parsed.is_ok(), row["valid"], "{count}");
            if let Ok(command) = parsed {
                assert_eq!(command.watch.max_message_bytes, row["bytes"]);
            }
        }
    }

    /// The WebSocket that `argv` asks for, and the token it is sent.
    fn asked(argv: &[&str], default_file: &str) -> (Uri, String) {
        let command = Command::try_parse_from([&["watch"], argv].concat());
        let args = command.unwrap_or_else(|error| panic!("{error}")).watch;
        let (_, url) = target(&args).expect("a target");
        (url.parse().expect("a URL"), token(&args, default_file))
    }

    /// The user's own token goes to the host of a link only if that is this
    /// machine, or if the user says so.
    #[test]
    fn a_link_gets_the_token_that_it_gets_from_the_reference() {
        let golden = golden("watch_golden.json");
        let directory = tempfile::tempdir().expect("a directory");
        let [default, other] = ["default", "other"].map(|name| {
            let file = directory.path().join(name);
            let holds = golden["files"][name].as_str().expect("a token");
            std::fs::write(&file, format!("{holds}\n")).expect("written");
            file.to_str().expect("text").to_owned()
        });
        let calls = golden["tokens"].as_array().expect("calls");
        assert_eq!(calls.len(), 31);
        for call in calls {
            let argv = call["argv"].as_array().expect("arguments").iter();
            let argv: Vec<String> = argv
                .map(|one| one.as_str().expect("text"))
                .map(|one| {
                    one.replace("{default}", &default)
                        .replace("{other}", &other)
                })
                .collect();
            let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
            let (url, sent) = asked(&argv, &default);
            let host = url.host().expect("a host").trim_matches(['[', ']']);
            assert_eq!(host, call["host"], "{}", call["name"]);
            let wanted = call["token"].as_str().unwrap_or_default();
            assert_eq!(sent, wanted, "{}", call["name"]);
        }
        // What a link is taken for is where the token goes.
        let (url, sent) = asked(&["https://localhost\\@warp.example/s/t"], &default);
        assert_eq!(
            (url.host(), sent.as_str()),
            (Some("localhost"), "from-default")
        );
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
