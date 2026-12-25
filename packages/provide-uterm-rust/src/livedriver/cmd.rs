// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The driver's command line.
//!
//! Standard output is the protocol's and gets one line of JSON a run. Help and
//! errors go to standard error.

use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::client::{run_scenario, ClientOptions};
use super::result::{RunStatus, ScenarioResult};
use super::scenario::{id_from_path, Scenario};
use super::serve::{run_serve, ServeOptions, DEFAULT_AUTH_MODE};
use crate::cli::{run_process, CliError, Console};
use crate::serverconfig::Secret;

/// Why a driver produced no report.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    /// The server did not start or stop as it should.
    #[error(transparent)]
    Server(#[from] CliError),
    /// The report could not be written.
    #[error("cannot write the report: {0}")]
    Output(#[from] std::io::Error),
    /// Anything else.
    #[error("{0}")]
    Failed(String),
}

/// Rust driver for the cross-language live conformance harness
/// (conformance/live/PROTOCOL.md). It observes; the harness judges.
#[derive(Parser)]
#[command(name = "uterm-live-driver", disable_help_subcommand = true)]
struct Args {
    #[command(subcommand)]
    role: Role,
}

#[derive(Subcommand)]
enum Role {
    /// run the Rust uterm server on an ephemeral port
    Serve {
        /// auth mode to start the server in
        #[arg(long, value_name = "MODE", default_value = DEFAULT_AUTH_MODE)]
        auth: String,
        /// optional TOML server config; without it the defaults are used
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// accepted because the protocol allows it, and not used
        #[arg(long, value_name = "FILE")]
        scenario: Option<PathBuf>,
    },
    /// run a scenario against a running server driver
    Client {
        /// origin reported by the server driver
        #[arg(long, value_name = "URL")]
        base_url: String,
        /// bearer token reported by the server driver
        #[arg(
            long,
            value_name = "TOKEN",
            default_value = "",
            hide_default_value = true
        )]
        token: String,
        /// scenario file to run
        #[arg(long, value_name = "FILE")]
        scenario: PathBuf,
    },
}

/// `value` as one line of JSON.
pub(super) fn line(value: &impl Serialize) -> Result<String, DriverError> {
    let mut text =
        serde_json::to_string(value).map_err(|error| DriverError::Failed(error.to_string()))?;
    text.push('\n');
    Ok(text)
}

async fn run_client(options: &ClientOptions, scenario: PathBuf) -> ScenarioResult {
    let id = id_from_path(&scenario);
    let loaded = tokio::task::spawn_blocking(move || Scenario::load(&scenario)).await;
    // One that cannot be read still makes a report: a driver that writes
    // nothing looks like one that crashed.
    let failed = |why: String| ScenarioResult::completed(id.as_str()).ended(RunStatus::Error, why);
    match loaded {
        Ok(Ok(scenario)) => run_scenario(&scenario, options).await,
        Ok(Err(error)) => failed(error.to_string()),
        Err(error) => failed(error.to_string()),
    }
}

/// Runs the driver with `args`, the program name first, and returns the exit
/// code. That is 0 whenever there is a report, whatever it says: the harness
/// reads it.
pub async fn run<I, T>(
    args: I,
    input: impl Read + Send + 'static,
    console: &Console,
    shutdown: &CancellationToken,
) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args = match Args::try_parse_from(args) {
        Ok(args) => args,
        Err(error) => {
            let text = error.render().to_string();
            if error.use_stderr() {
                console.err(&text);
                return 1;
            }
            // Asked for, as `--help` is.
            return i32::from(console.out(&text).is_err());
        }
    };
    let done = match args.role {
        Role::Serve {
            auth,
            config,
            scenario: _,
        } => {
            let auth_mode = Some(auth);
            let options = ServeOptions { auth_mode, config };
            run_serve(&options, input, console, shutdown).await
        }
        Role::Client {
            base_url,
            token,
            scenario,
        } => {
            let token = Secret::new(token);
            let options = ClientOptions { base_url, token };
            let report = tokio::select! {
                report = run_client(&options, scenario) => line(&report),
                () = shutdown.cancelled() => Err(DriverError::Failed("interrupted".to_owned())),
            };
            report.and_then(|report| Ok(console.out(&report)?))
        }
    };
    match done {
        Ok(()) => 0,
        Err(error) => {
            console.err(&format!("error: {error}\n"));
            1
        }
    }
}

/// [`run`] as a whole process, stopped by a signal.
#[must_use]
pub fn execute<I, T>(args: I, input: impl Read + Send + 'static, console: &Console) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    run_process(console, async |shutdown| {
        run(args, input, console, shutdown).await
    })
}
