// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Rust port of the provide-uterm terminal session platform.
//!
//! Wire-compatible with the Python reference implementation and with the Go,
//! C# and TypeScript ports. The module map mirrors the Go port's package map
//! (`packages/provide-uterm-go`), so a module here and a package there are
//! the same surface.

/// Release version, held equal to the repository root `VERSION`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod annotation;
pub mod ansi;
pub mod auth;
pub mod bridge;
pub mod capturestate;
pub mod channels;
pub mod cli;
pub mod client;
pub mod colors;
pub mod connectors;
pub mod controlchannel;
pub mod controlplane;
pub mod ctrlmsg;
pub mod deckmux;
pub mod defaults;
pub mod detection;
pub mod embed;
pub mod emulator;
pub mod fanout;
pub mod fileio;
pub mod filters;
pub mod frames;
pub mod gateway;
pub mod graphical;
pub mod gui;
pub mod hub;
pub mod lineeditor;
pub mod livedriver;
pub mod manager;
pub mod mcp;
pub mod policy;
pub mod pty;
pub mod pycompat;
pub mod recording;
pub mod redaction;
pub mod render;
pub mod replay;
pub mod sanitizer;
pub mod screen;
pub mod server;
pub mod serverauth;
pub mod serverconfig;
pub mod session;
pub mod sessionlogger;
pub mod shell;
pub mod termsession;
pub mod transports;
pub mod tunnel;
pub mod tunnelclient;
pub mod vnc;
pub mod vt;
