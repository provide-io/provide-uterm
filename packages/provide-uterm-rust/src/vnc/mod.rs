// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `vnc` — graphical consoles over RFB (Go `vnc`).
//!
//! - [`RfbClient`] is a direct RFB connection and [`LitevirtAiClient`] one
//!   tunnelled through litevirt's `ProxyVNC` gRPC stream; both are
//!   [`GraphicalSession`](crate::gui::GraphicalSession)s.
//! - [`serve_human_relay`] joins a browser's WebSocket to a litevirt console,
//!   and [`filter_rfb_input`] is the gate in it that stops a viewer without
//!   the lease from typing. What he holds down when he loses it or leaves is
//!   let go of ([`Pressed`]).
//!
//! An RFB server is untrusted: every size it sends is checked before anything
//! is allocated, payload buffers grow only as bytes arrive, and a message that
//! stalls half-way ends the session. Whether a target may be dialled at all
//! (the egress guard) is decided by the caller, as in the Go port.

mod auth;
mod console;
mod error;
mod filter;
mod gen;
mod human;
mod litevirt;
mod pressed;
mod proxy;
mod rfb;
mod rfb_client;
mod tracker;
mod wire;

#[cfg(test)]
mod tests;

pub use auth::VncPassword;
pub use error::VncError;
pub use filter::{filter_rfb_input, RelayPrincipal, MAX_CUT_TEXT};
pub(crate) use human::FAREWELL;
pub use human::{
    relay_websocket_config, serve_human_relay, DEFAULT_UPDATE_DRIVE_INTERVAL, DRIVE_FBUR,
    DRIVE_HANDSHAKE_WAIT,
};
pub use litevirt::LitevirtAiClient;
pub use pressed::Pressed;
pub use proxy::{dial_litevirt, LitevirtSecurity};
pub(crate) use proxy::{open_proxy_vnc, ProxyReader, ProxyWriter};
pub use rfb::{encode_key_event, encode_pointer_event};
pub use rfb_client::{dial_rfb, RfbClient, RfbOptions};
pub use tracker::FramebufferTracker;

pub use crate::policy::{
    Engine as PolicyEngine, Strict as StrictPolicyEngine, ERR_INSUFFICIENT_ROLE,
    ERR_NO_ACTIVE_LEASE, ERR_SESSION_INACTIVE,
};

/// Cap on either framebuffer side a server may announce.
pub const MAX_RFB_DIMENSION: u32 = crate::gui::MAX_DIMENSION;
/// Longest desktop name or refusal reason accepted from a server, in bytes.
const MAX_NAME_LEN: u32 = 4096;
