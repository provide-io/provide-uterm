// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Hosts the whole server inside another program, with one session, the
//! built-in demonstration, until Ctrl-C.
//!
//! ```text
//! cargo run --example embed_server
//! ```

#![allow(clippy::print_stdout)] // what it prints is what it is for

use std::error::Error;
use std::future::Future;

use provide_uterm::cli::{wait_ready, HostedOptions, HostedServer};
use provide_uterm::serverconfig::{config_from_toml, LoadOptions};

/// The same document `uterm server --config` reads. `dev_token` is for one's
/// own machine: the server signs a token and refuses any address but loopback.
/// For others to reach it, see `auth.mode = "jwt"`.
const CONFIG: &str = r#"
[server]
host = "127.0.0.1"
port = 0                      # any free one

[auth]
mode = "dev_token"

[[sessions]]
session_id = "demo"
display_name = "Demonstration"
connector_type = "shell"      # answers /help; "telnet" or "ssh" lead to a host
input_mode = "hijack"         # one at a time types, with a lease; "open": all may
"#;

/// Serves until `stop` ends, and tells `ready` the server's address and token
/// once the session can be used.
///
/// # Errors
///
/// When the configuration is refused or the address cannot be bound.
pub async fn serve(
    options: HostedOptions,
    ready: impl FnOnce(&str, &str),
    stop: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let config = config_from_toml(CONFIG, &LoadOptions::default())?;
    let server = HostedServer::start(config, options).await?;
    let url = server.base_url();
    let token = server.token().ok_or("no token was issued")?.clone();
    let sessions = server.sessions().clone();

    // The sessions reach the server over its own socket, so it has to serve
    // before they are ready.
    let serving = server.serve(stop);
    let announcing = async {
        wait_ready(&sessions).await;
        ready(&url, token.expose());
    };
    let (served, ()) = tokio::join!(serving, announcing);
    Ok(served?)
}

#[tokio::main]
#[allow(dead_code)] // the tests call `serve`
async fn main() -> Result<(), Box<dyn Error>> {
    let ready = |url: &str, token: &str| println!("serving {url}\nUTERM_TOKEN={token}");
    let stop = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    serve(HostedOptions::default(), ready, stop).await
}
