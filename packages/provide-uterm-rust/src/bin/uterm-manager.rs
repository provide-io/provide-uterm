// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm-manager` — the External Management Tier: spawns, supervises and
//! reports on a fleet of agents.

use std::io::Write as _;
use std::process::ExitCode;

use provide_uterm::manager::{self, ManagerConfig, ManagerOptions};

/// What `--help` prints.
const USAGE: &str = "\
Usage: uterm-manager [OPTIONS]

Spawns, supervises and reports on a fleet of agents.

Options:
      --host <HOST>            Address to listen on
      --port <PORT>            Port to listen on (0 picks a free one)
      --log-level <LEVEL>      Manager diagnostics (trace, debug, info, warn, error, critical)
  -h, --help                   Print this help and exit
      --version                Print the version and exit
";

/// Answers `--help` and `--version` without starting anything; `None` when
/// neither was asked for.
fn answer(args: &[String]) -> Option<String> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Some(USAGE.to_owned());
    }
    args.iter()
        .any(|arg| arg == "--version")
        .then(|| format!("uterm-manager {}\n", provide_uterm::VERSION))
}

fn serve() -> Result<(), String> {
    let mut config = ManagerConfig::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(text) = answer(&args) {
        return std::io::stdout()
            .write_all(text.as_bytes())
            .map_err(|error| format!("cannot write: {error}"));
    }
    config
        .apply_args(&args)
        .map_err(|error| error.to_string())?;
    if args.iter().any(|arg| arg == "--log-level") {
        config.validate().map_err(|error| error.to_string())?;
        let mut logging = provide_telemetry::TelemetryConfig::from_env()
            .map_err(|_| "invalid telemetry configuration".to_owned())?
            .logging;
        logging.module_levels.insert(
            "uterm.manager".to_owned(),
            config.log_level.trim().to_ascii_uppercase(),
        );
        provide_telemetry::configure_logging(logging);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start: {error}"))?;
    runtime
        .block_on(manager::run(config, ManagerOptions::default()))
        .map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "uterm-manager: {message}");
            ExitCode::FAILURE
        }
    }
}
