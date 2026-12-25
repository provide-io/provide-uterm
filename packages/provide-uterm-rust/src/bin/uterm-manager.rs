// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm-manager` — the External Management Tier: spawns, supervises and
//! reports on a fleet of agents.

use std::io::Write as _;
use std::process::ExitCode;

use provide_uterm::manager::{self, ManagerConfig, ManagerOptions};

fn serve() -> Result<(), String> {
    let mut config = ManagerConfig::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    config
        .apply_args(&args)
        .map_err(|error| error.to_string())?;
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
