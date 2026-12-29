// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a client carries is for the server it was given, and for none that
//! this one names. The error says which status it was, and not where it leads.

#![cfg(test)]

use std::error::Error;
use std::time::Duration;

use provide_uterm::client::{ControlWsClient, DialOptions, HijackClient};
use provide_uterm::transports::{ConnectOptions, ConnectionTransport as _, WebSocketTransport};
use provide_uterm::tunnelclient::Client;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const WAIT: Duration = Duration::from_secs(10);
/// How long nobody has to come for.
const QUIET: Duration = Duration::from_millis(50);

/// Everything an error and what led to it say.
fn said(error: &(dyn Error + 'static)) -> String {
    let because = error.source().map(said).unwrap_or_default();
    format!("{error} | {because}")
}

async fn dial(client: &str, at: &str) -> String {
    let url = format!("ws://{at}/tunnel/t");
    match client {
        "transport" => {
            let mut options = ConnectOptions::default();
            options.ws.url = Some(url);
            let transport = WebSocketTransport::new();
            said(&transport.connect("", 0, &options).await.unwrap_err())
        }
        "control socket" => {
            let dialled = ControlWsClient::connect(&url, &DialOptions::default()).await;
            said(&dialled.err().unwrap())
        }
        "tunnel" => {
            let client = Client::new(&url, "token").unwrap();
            said(&client.connect().await.unwrap_err())
        }
        _ => {
            let client = HijackClient::new(format!("http://{at}")).unwrap();
            let error = client.health().await.unwrap_err();
            format!("{} {}", said(&error), error.body())
        }
    }
}

#[tokio::test]
async fn nobody_goes_to_where_a_redirect_leads() {
    let elsewhere = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = elsewhere.local_addr().unwrap().to_string();
    for client in ["transport", "control socket", "tunnel", "hub client"] {
        for status in [301, 302, 303, 307, 308] {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = server.local_addr().unwrap().to_string();
            // A server's page of a redirect names its target too.
            let page = format!(r#"{{"error": "moved to {there}/away"}}"#);
            let answer = format!(
                "HTTP/1.1 {status} Moved\r\nLocation: http://{there}/away\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
            let answering = async {
                let (mut stream, _) = server.accept().await.unwrap();
                assert!(stream.read(&mut [0; 4096]).await.unwrap() > 0);
                stream.write_all(answer.as_bytes()).await.unwrap();
            };
            let both = async { tokio::join!(Box::pin(dial(client, &at)), answering) };
            let (error, ()) = tokio::time::timeout(WAIT, both).await.unwrap();
            assert!(error.contains(&status.to_string()), "{client}: {error}");
            for hidden in [there.as_str(), "away"] {
                assert!(!error.contains(hidden), "{client}: {error}");
            }
        }
    }
    let nobody = tokio::time::timeout(QUIET, elsewhere.accept()).await;
    assert!(nobody.is_err(), "somebody came");
}
