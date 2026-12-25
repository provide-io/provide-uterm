// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `ushell`: an interactive command shell inside the terminal, and the session
//! connector that serves it.
//!
//! Port of `provide.uterm.shell` / the Go `shell` package. The Python sandbox
//! behind the `py` command is not ported: the command says so.
//!
//! Like the reference, `fetch`, `cast` and `render` reach any address and
//! `cast` and `render` any readable file: this is a single-tenant shell, to be
//! offered only to a user who may do that anyway. Sizes, times and frame counts
//! are bounded.

mod connector;
mod context;
mod dispatcher;
mod download;
mod help;
mod linebuffer;
mod media;
mod output;
mod registry;

#[cfg(test)]
mod tests;

pub use connector::{ConnectorConfig, Frame, UshellConnector, MAX_PENDING_FRAMES, POLL_DELAY};
pub use context::{
    AnimatedResult, CommandOutput, DurableObjects, Env, KvStore, SessionLister, ShellContext,
    Storage,
};
pub use dispatcher::CommandDispatcher;
pub use download::{FETCH_TIMEOUT, MAX_DOWNLOAD_BYTES, MEDIA_TIMEOUT, USER_AGENT};
pub use linebuffer::{InvalidMaxLine, LineBuffer, DEFAULT_MAX_LINE, MAX_MAX_LINE};
pub use media::{parse_cast, CastError, DEFAULT_CAST_FPS, MAX_CAST_FRAMES, MAX_FPS};
pub use output::{
    error_msg, fmt_kv, fmt_table, heading, info_msg, success_msg, BANNER, BLUE, BOLD, CLEAR_SCREEN,
    CYAN, DEFAULT_KV_WIDTH, DIM, GREEN, MAGENTA, PROMPT, RED, RESET, YELLOW,
};
