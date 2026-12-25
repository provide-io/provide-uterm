// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `mcp` — the `uterm-mcp` server: the control plane of a provide-uterm
//! server as Model Context Protocol tools for a model to call.
//!
//! [`run`] serves the 28 tools of the Python reference over standard input
//! and output. Names, descriptions, schemas and result shapes are the
//! reference's; a client configuration works with either.
//!
//! The arguments come from a model and are untrusted:
//!
//! * each one is checked against its schema and bounded before use;
//! * every call passes one authorization check ([`Authorization`]);
//! * ids become path segments only when they are safe ones, and every request
//!   goes to the configured server and follows no redirect;
//! * patterns, URLs and hosts are vetted before they are forwarded;
//! * messages, concurrent calls, waits and responses are bounded;
//! * the configured credentials are removed from whatever a tool returns.
//!
//! A refusal is a tool result, so the model can read why.
//!
//! Standard output belongs to the protocol. Logging goes through
//! `provide-telemetry`, which writes to standard error. The protocol library
//! traces message payloads at `TRACE`: a process that installs a `tracing`
//! subscriber should leave the `rmcp` target above that level.

mod args;
mod auth;
mod dispatch;
mod hosts;
mod patterns;
mod policy;
mod secrets;
mod server;
mod tools;
mod validators;

#[cfg(test)]
mod tests;

use thiserror::Error;

use crate::client::ClientError;

pub use args::{ArgumentError, ArgumentFault, ArgumentIssue, MAX_LIST_ITEMS, MAX_TEXT_CHARS};
pub use auth::{Authorization, McpPrincipal};
pub use dispatch::MAX_KEYSTROKE_BYTES;
pub use hosts::{inet_aton, is_internal_host};
pub use patterns::{has_catastrophic_construct, PatternError, UserPattern, MAX_USER_PATTERN_LEN};
pub use policy::{
    is_allowed_connector, required_role, role_at_least, Role, ALLOWED_CONNECTOR_TYPES,
};
pub use rmcp::model::{CallToolResult, Tool as ToolDefinition};
pub use server::{run, Config, McpServer, MAX_CONCURRENT_CALLS, MAX_MESSAGE_BYTES};

/// Why the server could not be set up, or stopped.
#[derive(Debug, Error)]
pub enum McpError {
    /// Not `viewer`, `operator` or `admin`.
    #[error("unknown role {0:?}: expected admin, operator or viewer")]
    UnknownRole(String),
    /// A header that is not `name: value`. It is not repeated here, since it
    /// may hold a credential.
    #[error("malformed header: expected \"name: value\"")]
    MalformedHeader,
    /// The URL, prefix or headers of the server to control are unusable.
    #[error(transparent)]
    Client(#[from] ClientError),
    /// The peer did not open the session as the protocol wants, or the
    /// transport failed.
    #[error("mcp session failed: {0}")]
    Session(&'static str),
}
