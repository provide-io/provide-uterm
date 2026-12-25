// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm listen`: telnet and SSH listeners whose every client is a session on
//! a WebSocket terminal server.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Args;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::console::display_url;
use super::{CliError, Console};
use crate::auth::{AuthorizedKeysFileResolver, SshKeyResolver};
use crate::colors::ColorMode;
use crate::defaults::{BIND_ALL, GATEWAY_TELNET_PORT};
use crate::gateway::{
    GatewayError, SshGatewayOptions, SshWsGateway, TelnetGatewayOptions, TelnetWsGateway,
    TextEncoding, UpstreamOptions,
};

/// Arguments of `uterm listen`. The URL can carry a token, so no `Debug`.
#[derive(Args, Clone)]
pub(super) struct ListenArgs {
    /// upstream WebSocket terminal URL
    #[arg(value_name = "WS_URL")]
    ws_url: String,
    /// telnet TCP listen port (0 to disable)
    #[arg(long, short, value_name = "PORT", default_value_t = GATEWAY_TELNET_PORT)]
    port: u16,
    /// SSH listen port (0 to disable)
    #[arg(long, value_name = "PORT", default_value_t = 0)]
    ssh_port: u16,
    /// bind address
    #[arg(long, value_name = "ADDR", default_value = BIND_ALL)]
    bind: String,
    /// SSH host private key file (ephemeral key used if omitted)
    #[arg(long, value_name = "FILE")]
    server_key: Option<PathBuf>,
    /// ANSI color downgrade mode
    #[arg(long, value_name = "MODE", default_value = "passthrough", value_parser = color_mode)]
    color_mode: ColorMode,
    /// Codec used to turn upstream WebSocket TEXT frames into bytes for the
    /// telnet client: latin-1, cp437 or utf-8
    ///
    /// latin-1 suits a BYTE-TRANSPARENT upstream, whose frames carry code
    /// points 0-255 that are really byte values. Use cp437 (or the codec your
    /// client decodes with) when the upstream sends real text: encoding
    /// characters above U+00FF as latin-1 replaces every one with '?', which
    /// silently destroys box drawing and ANSI art.
    #[arg(long, value_name = "CODEC", default_value = "latin-1", value_parser = text_encoding)]
    text_encoding: TextEncoding,
    /// Disable RFC 1091 TTYPE / RFC 1572 NEW-ENVIRON negotiation on the telnet
    /// listener
    ///
    /// The gateway otherwise reads the client's TERM and COLORTERM, derives a
    /// colour palette, and forwards it to the upstream WS as ?colormode=... --
    /// rarely needs turning off, but useful for clients that mishandle IAC DO
    /// options.
    #[arg(long)]
    no_iac_negotiate: bool,
    /// Path to an OpenSSH authorized_keys file
    ///
    /// When set, the SSH listener calls the resolver during pubkey auth;
    /// matching keys inject a ResolvedIdentity forwarded to the upstream as an
    /// identity control frame (first WS message). Lines support subject="..."
    /// and claim-<name>="..." options to populate the identity's subject and
    /// claims. Unknown keys fall through to password auth unless
    /// --require-authorized-keys is set.
    // Reason: help text, not markdown.
    #[allow(clippy::doc_markdown)]
    #[arg(long, value_name = "FILE")]
    authorized_keys: Option<PathBuf>,
    /// Reject SSH connections whose pubkey is not in --authorized-keys
    ///
    /// Disables password and keyboard-interactive fallback so unknown keys
    /// can't sneak through. Requires --authorized-keys.
    #[arg(long)]
    require_authorized_keys: bool,
    /// Explicitly allow an SSH listener without required public-key auth on a
    /// non-loopback bind address
    ///
    /// Only use this behind another access-control layer.
    #[arg(long)]
    allow_unauthenticated_ssh: bool,
    /// Explicitly allow the plaintext telnet listener on a non-loopback bind
    /// address
    ///
    /// Only use this behind another access-control layer.
    #[arg(long)]
    allow_unauthenticated_telnet: bool,
}

fn color_mode(text: &str) -> Result<ColorMode, String> {
    text.parse()
        .map_err(|_| "must be passthrough, 256 or 16".to_owned())
}

/// The codecs a terminal decodes with, under Python's names for them.
fn text_encoding(text: &str) -> Result<TextEncoding, String> {
    match text.to_ascii_lowercase().replace('_', "-").as_str() {
        "latin-1" | "latin1" | "l1" | "iso-8859-1" | "iso8859-1" => Ok(TextEncoding::Latin1),
        "cp437" | "437" | "ibm437" => Ok(TextEncoding::Cp437),
        "utf-8" | "utf8" => Ok(TextEncoding::Utf8),
        _ => Err("must be latin-1, cp437 or utf-8".to_owned()),
    }
}

enum Gateway {
    Telnet(TelnetWsGateway),
    Ssh(SshWsGateway),
}

/// A gateway and where it listens.
struct Server {
    gateway: Gateway,
    listener: TcpListener,
    banner: String,
}

async fn telnet_server(args: &ListenArgs) -> Result<Server, CliError> {
    let options = TelnetGatewayOptions {
        upstream: UpstreamOptions {
            color_mode: args.color_mode,
            text_encoding: args.text_encoding,
            ..UpstreamOptions::default()
        },
        iac_negotiate: !args.no_iac_negotiate,
        allow_unauthenticated: args.allow_unauthenticated_telnet,
        ..TelnetGatewayOptions::default()
    };
    let gateway = TelnetWsGateway::new(&args.ws_url, options)?;
    let listener = gateway.start(&args.bind, args.port).await?;
    Ok(Server {
        gateway: Gateway::Telnet(gateway),
        listener,
        banner: format!(
            "uterm listen  telnet://{}:{}  ->  {}",
            args.bind,
            args.port,
            display_url(&args.ws_url)
        ),
    })
}

async fn ssh_server(args: &ListenArgs) -> Result<Server, CliError> {
    let resolver = args.authorized_keys.as_ref().map(|path| {
        let resolver: Arc<dyn SshKeyResolver> = Arc::new(AuthorizedKeysFileResolver::new(path));
        resolver
    });
    let options = SshGatewayOptions {
        upstream: UpstreamOptions {
            color_mode: args.color_mode,
            ..UpstreamOptions::default()
        },
        server_key: args.server_key.clone(),
        key_resolver: resolver,
        require_resolver: args.require_authorized_keys,
        allow_unauthenticated: args.allow_unauthenticated_ssh,
        ..SshGatewayOptions::default()
    };
    let gateway = SshWsGateway::new(&args.ws_url, options)?;
    let listener = gateway.start(&args.bind, args.ssh_port).await?;
    let suffix = args.authorized_keys.as_ref().map(|path| {
        let mode = if args.require_authorized_keys {
            "required"
        } else {
            "optional"
        };
        format!("   [pubkey: {} ({mode})]", path.display())
    });
    Ok(Server {
        gateway: Gateway::Ssh(gateway),
        listener,
        banner: format!(
            "uterm listen  ssh://{}:{}     ->  {}{}",
            args.bind,
            args.ssh_port,
            display_url(&args.ws_url),
            suffix.unwrap_or_default()
        ),
    })
}

/// Opens every listener asked for, or none.
async fn build(args: &ListenArgs) -> Result<Vec<Server>, CliError> {
    if args.port == 0 && args.ssh_port == 0 {
        return Err(CliError::Failed(
            "at least one of --port or --ssh-port must be non-zero".to_owned(),
        ));
    }
    if args.require_authorized_keys && args.authorized_keys.is_none() {
        return Err(CliError::Failed(
            "--require-authorized-keys requires --authorized-keys to be set".to_owned(),
        ));
    }
    let mut servers = Vec::new();
    if args.port != 0 {
        servers.push(telnet_server(args).await?);
    }
    if args.ssh_port != 0 {
        servers.push(ssh_server(args).await?);
    }
    Ok(servers)
}

/// Serves until `shutdown`, or until one of the servers fails, which ends them
/// all.
async fn serve(
    servers: Vec<Server>,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let mut serving: JoinSet<Result<(), GatewayError>> = JoinSet::new();
    let stop = shutdown.child_token();
    for server in servers {
        console.line(&server.banner)?;
        let stop = stop.clone();
        serving.spawn(async move {
            match server.gateway {
                Gateway::Telnet(gateway) => gateway.serve(server.listener, stop.cancelled()).await,
                Gateway::Ssh(gateway) => gateway.serve(server.listener, stop.cancelled()).await,
            }
        });
    }
    let mut result = Ok(());
    while let Some(ended) = serving.join_next().await {
        stop.cancel();
        let ended = ended.map_err(|e| CliError::Failed(e.to_string()));
        let ended = ended.and_then(|ended| Ok(ended?));
        result = result.and(ended);
    }
    result
}

/// Runs `uterm listen`.
pub(super) async fn run_listen(
    args: ListenArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let servers = build(&args).await?;
    serve(servers, console, shutdown).await
}

#[cfg(test)]
mod tests {
    use super::{color_mode, text_encoding};
    use crate::colors::ColorMode;
    use crate::gateway::TextEncoding;

    #[test]
    fn modes_and_codecs_have_the_names_the_reference_takes() {
        assert_eq!(color_mode("256"), Ok(ColorMode::Mode256));
        assert!(color_mode("neon").is_err());
        assert_eq!(text_encoding("latin-1"), Ok(TextEncoding::Latin1));
        assert_eq!(text_encoding("ISO_8859_1"), Ok(TextEncoding::Latin1));
        assert_eq!(text_encoding("cp437"), Ok(TextEncoding::Cp437));
        assert_eq!(text_encoding("UTF8"), Ok(TextEncoding::Utf8));
        assert!(text_encoding("ebcdic").is_err());
    }
}
