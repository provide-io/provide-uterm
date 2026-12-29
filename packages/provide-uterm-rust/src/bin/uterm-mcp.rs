// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm-mcp` — the provide-uterm MCP tool server, spoken over stdio.

use std::io::Write as _;
use std::process::ExitCode;

use clap::Parser;
use provide_uterm::mcp::{self, Config, McpError, Role};

/// Serve the provide-uterm tools to an MCP client over stdin and stdout.
#[derive(Parser)]
#[command(name = "uterm-mcp", version)]
struct Args {
    /// Base URL of the provide-uterm server.
    #[arg(long)]
    url: String,
    /// Path prefix for worker endpoints.
    #[arg(long)]
    entity_prefix: Option<String>,
    /// Default role for the stdio caller.
    #[arg(long, default_value = "operator", value_parser = ["admin", "operator", "viewer"])]
    role: String,
    /// Extra request header as 'key: value' (repeatable).
    #[arg(long = "header")]
    headers: Vec<String>,
}

fn config(args: &Args) -> Result<Config, McpError> {
    let mut config = Config::new(args.url.as_str());
    if let Some(prefix) = &args.entity_prefix {
        prefix.clone_into(&mut config.entity_prefix);
    }
    config.default_role = args.role.parse::<Role>()?;
    for line in &args.headers {
        config = config.header_line(line)?;
    }
    Ok(config)
}

fn serve(args: &Args) -> Result<(), String> {
    let config = config(args).map_err(|error| error.to_string())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start: {error}"))?;
    runtime
        .block_on(mcp::run(&config))
        .map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    match serve(&Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            // Standard output carries the protocol; a failure goes to stderr.
            let _ = writeln!(std::io::stderr(), "uterm-mcp: {message}");
            ExitCode::FAILURE
        }
    }
}
