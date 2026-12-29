// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The programs under `examples/` do what they say.

#![cfg(unix)]
// Reason: a test asserts by panicking, and the programs are modules here.
#![allow(clippy::expect_used, unreachable_pub)]

#[path = "../examples/client.rs"]
mod client;
#[path = "../examples/custom_connector.rs"]
mod custom_connector;
#[path = "../examples/embed_server.rs"]
mod embed_server;

use std::path::Path;
use std::time::Duration;

use provide_uterm::cli::{wait_ready, HostedOptions};
use provide_uterm::client::HijackClient;
use tokio::sync::oneshot;

/// How long an example may take.
const WAIT: Duration = Duration::from_secs(30);

/// The token goes nowhere near the user's own.
fn options(scratch: &Path) -> HostedOptions {
    HostedOptions {
        dev_token_path: Some(scratch.join("dev_token")),
        ..HostedOptions::default()
    }
}

fn client_of(url: &str, token: &str) -> HijackClient {
    let client = HijackClient::builder(url).bearer_token(token);
    client.build().expect("a client")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_types_into_the_embedded_server() {
    let scratch = tempfile::tempdir().expect("a directory");
    let (ready, readied) = oneshot::channel();
    let (stop, stopped) = oneshot::channel::<()>();
    let announce = move |url: &str, token: &str| {
        let _ = ready.send((url.to_owned(), token.to_owned()));
    };
    let serving = embed_server::serve(options(scratch.path()), announce, async {
        let _ = stopped.await;
    });
    let using = async move {
        let (url, token) = readied.await.expect("ready");
        let client = client_of(&url, &token);
        let ids = client::sessions(&client).await.expect("sessions");
        assert_eq!(ids, ["demo"]);
        // Twice: the first has given the session back.
        for text in ["six times seven is 42", "and that is all"] {
            let command = format!("/say {text}");
            let screen = client::run(&client, "demo", &command, text).await;
            assert!(screen.expect("shown").contains("Message appended."));
        }
        let _ = stop.send(());
    };
    let both = async { tokio::join!(serving, using) };
    let (served, ()) = tokio::time::timeout(WAIT, both).await.expect("in time");
    served.expect("served");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_a_custom_type_is_like_any_other() {
    let scratch = tempfile::tempdir().expect("a directory");
    custom_connector::install();
    let server = custom_connector::server(options(scratch.path())).await;
    let server = server.expect("a server");
    let client = client_of(
        &server.base_url(),
        server.token().expect("a token").expose(),
    );
    let sessions = server.sessions().clone();
    let (stop, stopped) = oneshot::channel::<()>();
    let using = async move {
        wait_ready(&sessions).await;
        let screen = client::run(&client, "loud", "anybody there", "ANYBODY THERE").await;
        let screen = screen.expect("an answer");
        assert!(screen.contains("say something"), "{screen}");
        let _ = stop.send(());
    };
    let serving = server.serve(async {
        let _ = stopped.await;
    });
    let both = async { tokio::join!(serving, using) };
    let (served, ()) = tokio::time::timeout(WAIT, both).await.expect("in time");
    served.expect("served");
}
