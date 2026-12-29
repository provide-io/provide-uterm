// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `pty` connector: a program on this very machine, in a terminal of its
//! own. Who may have one started is the server's to judge.

use std::sync::Arc;

use serde_json::{Map, Value};

use super::base::{Label, TransportConnector};
use super::capture::check_size;
use super::config::Config;
use super::{ConnectorError, PtyTransport};
use crate::emulator::Encoding;
use crate::pty::PtyConnector;
use crate::termsession::{Options, SendEncoding, TransportSession};
use crate::transports::{ConnectOptions, ConnectionTransport};

pub(super) fn pty(
    session_id: &str,
    display_name: &str,
    config: &Map<String, Value>,
) -> Result<TransportConnector, ConnectorError> {
    // The program's side checks its own configuration.
    let program = PtyConnector::new(session_id, display_name, config.clone())?;
    let input_mode = Config::unchecked(config).input_mode()?;
    let size = program.size();
    check_size(size.cols(), size.rows())?;
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "pty",
        upstream: vec![("command", program.command().to_owned())],
    };
    let program = Arc::new(program);
    let build = move || {
        let transport = Arc::new(PtyTransport::new(Arc::clone(&program)));
        let started = Arc::clone(&transport);
        let connect = Box::new(move || {
            let transport = Arc::clone(&started);
            Box::pin(async move { transport.connect("", 0, &ConnectOptions::default()).await }) as _
        });
        let options = Options {
            cols: size.cols(),
            rows: size.rows(),
            send_encoding: SendEncoding::Utf8,
            receive_encoding: Encoding::Utf8,
            control_frames: false,
        };
        TransportSession::new(transport, connect, options).map(Arc::new)
    };
    Ok(TransportConnector::new(label, input_mode, Box::new(build)))
}
