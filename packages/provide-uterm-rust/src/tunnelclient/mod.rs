// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tunnel client stack: share a terminal, forward a TCP port or inspect
//! HTTP traffic through a tunnel server.
//!
//! Port of `provide.uterm.tunnel` (protocol, client, PTY capture, HTTP proxy,
//! interception) and the Go `tunnelclient` package, plus the bridging loops of
//! the `share`, `tunnel` and `inspect` commands.
//!
//! The wire is one binary WebSocket message per frame: `[channel][flags][payload]`.

mod client;
mod control;
mod dial;
mod forward;
mod http_proxy;
mod inspect;
mod intercept;
mod protocol;
mod proxy_server;
#[cfg(unix)]
mod ptycapture;
mod pystr;
mod register;
#[cfg(unix)]
mod share;
mod unread;

pub use client::{
    Client, ClientError, ClientOptions, TunnelEnded, BACKOFF_SCHEDULE, MAX_MESSAGE_BYTES,
    MAX_SEND_BYTES,
};
pub use control::{open_http_frame, open_tcp_frame, open_terminal_frame, resize_frame};
pub use forward::{serve_forward, ForwardError, FORWARD_LINGER};
pub use http_proxy::{encode_body, format_log_line, is_binary_content_type, BODY_MAX_BYTES};
pub use inspect::{decode_action_message, InspectError, InspectSession, LogSink};
pub use intercept::{
    parse_action_message, sanitize_headers, Action, Decision, InterceptGate, PendingDecision,
    DENYLISTED_HEADERS, MAX_PENDING,
};
pub use protocol::{
    decode_control, decode_frame, encode_control, encode_control_bytes, encode_frame, Frame,
    ProtocolError, CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, CHANNEL_TCP, FLAG_DATA, FLAG_EOF,
};
pub use proxy_server::ProxyLimits;
#[cfg(unix)]
pub use ptycapture::{PtyError, PtySource, SpawnedPty, TtyProxy, DEFAULT_TERM_SIZE};
pub(crate) use register::expand_user;
pub use register::{
    create_tunnel, read_tunnel_token, resolve_ws_endpoint, share_display_name, RegisterError,
    TunnelInfo,
};
#[cfg(unix)]
pub use share::{bridge_share, ShareError};
