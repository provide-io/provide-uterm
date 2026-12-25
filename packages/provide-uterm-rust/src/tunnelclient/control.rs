// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The control frames the client sends, with the reference's key order, so the
//! bytes match `json.dumps(msg, separators=(",", ":"))`.

use super::protocol::{encode_control_bytes, CHANNEL_HTTP, CHANNEL_TCP};

/// Opens the terminal channel (`TunnelClient.open_terminal`).
#[must_use]
pub fn open_terminal_frame(cols: u16, rows: u16) -> Vec<u8> {
    encode_control_bytes(
        format!(
            r#"{{"type":"open","channel":1,"tunnel_type":"terminal","term_size":[{cols},{rows}]}}"#
        )
        .as_bytes(),
    )
}

/// Reports a terminal resize (`TunnelClient.send_resize`).
#[must_use]
pub fn resize_frame(cols: u16, rows: u16) -> Vec<u8> {
    encode_control_bytes(
        format!(r#"{{"type":"resize","channel":1,"cols":{cols},"rows":{rows}}}"#).as_bytes(),
    )
}

fn open_port(channel: u8, tunnel_type: &str, port: u16) -> Vec<u8> {
    encode_control_bytes(
        format!(
            r#"{{"type":"open","channel":{channel},"tunnel_type":"{tunnel_type}","local_port":{port}}}"#
        )
        .as_bytes(),
    )
}

/// Opens the TCP relay channel (`uterm tunnel`).
#[must_use]
pub fn open_tcp_frame(local_port: u16) -> Vec<u8> {
    open_port(CHANNEL_TCP, "tcp", local_port)
}

/// Opens the HTTP inspection channel (`uterm inspect`).
#[must_use]
pub fn open_http_frame(local_port: u16) -> Vec<u8> {
    open_port(CHANNEL_HTTP, "http", local_port)
}
