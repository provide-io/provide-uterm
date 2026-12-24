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

pub mod pycompat;
pub mod defaults;
pub mod controlchannel;
pub mod channels;
pub mod sanitizer;
pub mod redaction;
pub mod filters;
pub mod lineeditor;
pub mod auth;
pub mod ansi;
pub mod colors;
pub mod screen;
pub mod fileio;
pub mod policy;
pub mod ctrlmsg;
pub mod frames;
pub mod recording;
pub mod sessionlogger;
pub mod vt;
pub mod replay;
pub mod session;
pub mod detection;
pub mod annotation;
pub mod deckmux;
pub mod gui;
pub mod tunnel;
