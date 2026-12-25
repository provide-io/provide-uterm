// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `shell` connector: a local program in a PTY.

use std::sync::Arc;

use serde_json::{Map, Value};

use super::base::{Label, TransportConnector};
use super::config::Config;
use super::{ConnectorError, PtyTransport};
use crate::emulator::Encoding;
use crate::termsession::{Options, SendEncoding, TransportSession};
use crate::transports::{ConnectOptions, ConnectionTransport, DEFAULT_COLS, DEFAULT_ROWS};

const KEYS: [&str; 4] = ["input_mode", "command", "cols", "rows"];

/// Largest side a terminal here may have: `vt::MAX_DIMENSION`.
const MAX_SIDE: u16 = 2048;

pub(super) fn shell(
    session_id: &str,
    config: &Map<String, Value>,
) -> Result<TransportConnector, ConnectorError> {
    let config = Config::new("shell", config, &KEYS)?;
    let command = config.argv("command")?;
    let cols = config.number("cols", DEFAULT_COLS, MAX_SIDE)?;
    let rows = config.number("rows", DEFAULT_ROWS, MAX_SIDE)?;
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "shell",
        upstream: vec![("upstream", "local shell".to_owned())],
    };
    let build = move || {
        let transport = Arc::new(PtyTransport::new(command.clone()));
        let spawned = Arc::clone(&transport);
        let connect = Box::new(move || {
            let transport = Arc::clone(&spawned);
            Box::pin(async move {
                let options = ConnectOptions {
                    cols,
                    rows,
                    ..ConnectOptions::default()
                };
                transport.connect("", 0, &options).await
            }) as _
        });
        // A local program writes UTF-8, unlike a BBS.
        let options = Options {
            cols,
            rows,
            send_encoding: SendEncoding::Utf8,
            receive_encoding: Encoding::Utf8,
            control_frames: false,
        };
        TransportSession::new(transport, connect, options).map(Arc::new)
    };
    Ok(TransportConnector::new(
        label,
        config.input_mode()?,
        Box::new(build),
    ))
}
