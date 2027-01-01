// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm mcp-config` — print a copy-pasteable `mcpServers` JSON snippet.
//!
//! Port of `provide.uterm.cli.mcp_config`: generates configuration for Claude
//! Desktop, Cursor, Antigravity, and other MCP hosts pointing at `uterm-mcp`.

use clap::{Args, ValueEnum};
use serde_json::{json, Value};

use super::{CliError, Console};

/// Default base URL for the `provide-uterm` server.
pub const DEFAULT_MCP_URL: &str = "http://127.0.0.1:8780";

/// Default role for the MCP client.
pub const DEFAULT_MCP_ROLE: &str = "viewer";

/// Allowed roles for `uterm mcp-config --role`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum McpRole {
    /// Read-only viewer role.
    #[default]
    Viewer,
    /// Interactive operator role.
    Operator,
    /// Full administrative role.
    Admin,
}

impl McpRole {
    /// Wire-format role string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }
}

/// Arguments of `uterm mcp-config`.
#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct McpConfigArgs {
    /// Base URL of the provide-uterm server
    #[arg(long, default_value = DEFAULT_MCP_URL)]
    pub url: String,
    /// Default role for the MCP client
    #[arg(long, value_enum, default_value_t = McpRole::Viewer)]
    pub role: McpRole,
}

impl Default for McpConfigArgs {
    fn default() -> Self {
        Self {
            url: DEFAULT_MCP_URL.to_owned(),
            role: McpRole::Viewer,
        }
    }
}

/// Builds the `mcpServers` JSON object for `uterm-mcp`.
#[must_use]
pub fn build_mcp_config(url: &str, role: McpRole) -> Value {
    let trimmed = url.trim_end_matches('/');
    json!({
        "mcpServers": {
            "uterm": {
                "command": "uterm-mcp",
                "args": ["--url", trimmed, "--role", role.as_str()],
            }
        }
    })
}

/// Executes `uterm mcp-config` and prints formatted JSON to stdout.
pub(super) fn run_mcp_config(args: &McpConfigArgs, console: &Console) -> Result<(), CliError> {
    let payload = build_mcp_config(&args.url, args.role);
    let formatted = serde_json::to_string_pretty(&payload)
        .map_err(|error| CliError::Failed(error.to_string()))?;
    console.line(&formatted)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn builds_expected_json_and_strips_trailing_slash() {
        let cfg = build_mcp_config("http://127.0.0.1:9000///", McpRole::Operator);
        assert_eq!(
            cfg,
            json!({
                "mcpServers": {
                    "uterm": {
                        "command": "uterm-mcp",
                        "args": ["--url", "http://127.0.0.1:9000", "--role", "operator"]
                    }
                }
            })
        );
    }
}
