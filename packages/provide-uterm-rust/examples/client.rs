// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Takes over a session of a running server, types a command, waits for what
//! it prints, and hands the session back. The session's `input_mode` has to be
//! `hijack`; in `open` mode everybody types and there is no lease to take.
//!
//! ```text
//! UTERM_TOKEN=... cargo run --example client -- http://127.0.0.1:8780 demo 'uname -a'
//! ```
//!
//! `uterm server` prints its address and says where its token is; so does the
//! `embed_server` example. Without a command it lists the sessions.

#![allow(clippy::print_stdout)] // what it prints is what it is for

use std::error::Error;
use std::time::Duration;

use provide_uterm::client::{AcquireOptions, HijackClient, SendOptions};
use serde_json::Value;

/// How often the screen is looked at, and how many times.
const POLL: Duration = Duration::from_millis(100);
const POLLS: usize = 100;

/// The ids of the sessions the token may see.
///
/// # Errors
///
/// When the server cannot be reached or refuses.
pub async fn sessions(client: &HijackClient) -> Result<Vec<String>, Box<dyn Error>> {
    let listed = client.list_sessions().await?;
    let sessions = listed.as_array().ok_or("not a list of sessions")?;
    let ids = sessions.iter().filter_map(|it| it["session_id"].as_str());
    Ok(ids.map(str::to_owned).collect())
}

/// Types `command` into `session` and gives the screen once `expected` is on
/// it.
///
/// # Errors
///
/// When the session is taken, the server refuses, or `expected` never shows.
pub async fn run(
    client: &HijackClient,
    session: &str,
    command: &str,
    expected: &str,
) -> Result<String, Box<dyn Error>> {
    // While the lease lasts, nobody else types. One held for longer than
    // `lease_s` needs `HijackClient::heartbeat`.
    let lease = client.acquire(session, &AcquireOptions::default()).await?;
    let hijack_id = lease["hijack_id"].as_str().ok_or("no hijack id")?;

    let shown = type_and_wait(client, session, hijack_id, command, expected).await;
    // Whatever happened: a lease that is not given back blocks the session
    // until it runs out.
    client.release(session, hijack_id).await?;
    shown
}

async fn type_and_wait(
    client: &HijackClient,
    session: &str,
    hijack_id: &str,
    command: &str,
    expected: &str,
) -> Result<String, Box<dyn Error>> {
    let keys = format!("{command}\r");
    let options = SendOptions::default();
    client.send(session, hijack_id, &keys, &options).await?;
    for _ in 0..POLLS {
        let answer = client.snapshot(session, hijack_id, None).await?;
        if let Some(screen) = answer["snapshot"]["screen"].as_str() {
            if screen.contains(expected) {
                return Ok(screen.to_owned());
            }
        }
        tokio::time::sleep(POLL).await;
    }
    Err(format!("{expected:?} never showed").into())
}

#[tokio::main]
#[allow(dead_code)] // the tests call `run`
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: client BASE_URL [SESSION COMMAND]";
    let mut client = HijackClient::builder(args.next().ok_or(usage)?);
    if let Ok(token) = std::env::var("UTERM_TOKEN") {
        client = client.bearer_token(&token);
    }
    let client = client.build()?;

    let (Some(session), Some(command)) = (args.next(), args.next()) else {
        println!("{}", Value::from(sessions(&client).await?));
        return Ok(());
    };
    // What is typed is echoed; the marker is not on that line as printed.
    let command = format!("{command}; echo do''ne");
    println!("{}", run(&client, &session, &command, "done").await?);
    Ok(())
}
