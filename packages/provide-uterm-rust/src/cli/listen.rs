// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm listen`: a telnet listener whose every client is a session on a
//! WebSocket terminal server. People come in over SSH by `uterm gateway`.

use clap::Args;
use tokio_util::sync::CancellationToken;

use super::console::display_url;
use super::{CliError, Console};
use crate::colors::ColorMode;
use crate::defaults::{BIND_ALL, GATEWAY_TELNET_PORT};
use crate::gateway::{TelnetGatewayOptions, TelnetWsGateway, TextEncoding, UpstreamOptions};

/// Arguments of `uterm listen`. The URL can carry a token, so no `Debug`.
#[derive(Args, Clone)]
pub(super) struct ListenArgs {
    /// upstream WebSocket terminal URL
    #[arg(value_name = "WS_URL")]
    ws_url: String,
    /// telnet TCP listen port
    #[arg(long, short, value_name = "PORT", default_value_t = GATEWAY_TELNET_PORT)]
    port: u16,
    /// bind address
    #[arg(long, value_name = "ADDR", default_value = BIND_ALL)]
    bind: String,
    /// ANSI color downgrade mode (passthrough, 256 or 16)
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

/// Runs `uterm listen`.
pub(super) async fn run_listen(
    args: ListenArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    if args.port == 0 {
        return Err(CliError::Failed("--port must be non-zero".to_owned()));
    }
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
    console.line(&format!(
        "uterm listen  telnet://{}:{}  ->  {}",
        args.bind,
        args.port,
        display_url(&args.ws_url)
    ))?;
    Ok(gateway.serve(listener, shutdown.cancelled()).await?)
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
