// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connector type of one's own, `shout`: a session whose upstream is neither
//! a shell nor a remote host but code in this program. It answers every line
//! in capitals.
//!
//! ```text
//! cargo run --example custom_connector
//! ```
//!
//! What is to be written is a `ConnectionTransport`, which moves bytes. The
//! screen, the input mode, pausing and starting again are `TransportConnector`'s.

#![allow(clippy::print_stdout)] // what it prints is what it is for

use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use provide_uterm::cli::{wait_ready, HostedOptions, HostedServer};
use provide_uterm::connectors::{
    register, registered_types, ConnectorError, Label, TransportConnector,
};
use provide_uterm::pty::InputMode;
use provide_uterm::serverconfig::{config_from_toml, LoadOptions};
use provide_uterm::termsession::{Options, TransportSession};
use provide_uterm::transports::{
    ConnectOptions, ConnectionTransport, TransportError, TransportFuture,
};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

/// The type name sessions ask for.
pub const KIND: &str = "shout";

/// How many answers may wait to be read.
const QUEUE: usize = 64;

/// The upstream. A real one would hold a socket, a serial port or a process.
#[derive(Default)]
struct Shout {
    greeting: String,
    /// Where answers go; `None` while disconnected.
    answers: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    /// Where they are read from.
    incoming: tokio::sync::Mutex<Option<mpsc::Receiver<Vec<u8>>>>,
}

impl Shout {
    fn answers(&self) -> Option<mpsc::Sender<Vec<u8>>> {
        let answers = self.answers.lock();
        answers.unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set_answers(&self, to: Option<mpsc::Sender<Vec<u8>>>) {
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = to;
    }
}

impl ConnectionTransport for Shout {
    fn connect<'a>(
        &'a self,
        _host: &'a str,
        _port: u16,
        _options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async {
            let (answers, incoming) = mpsc::channel(QUEUE);
            let greeting = format!("{}\r\n> ", self.greeting).into_bytes();
            answers
                .send(greeting)
                .await
                .map_err(|_| TransportError::NotConnected)?;
            *self.incoming.lock().await = Some(incoming);
            self.set_answers(Some(answers));
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        // The reader finds the channel closed once it has read what is left.
        self.set_answers(None);
        Box::pin(async { Ok(()) })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            let answers = self.answers().ok_or(TransportError::NotConnected)?;
            let mut answer = data.to_ascii_uppercase();
            if answer.ends_with(b"\r") {
                answer.extend_from_slice(b"\n> ");
            }
            let sent = answers.send(answer).await;
            sent.map_err(|_| TransportError::NotConnected)
        })
    }

    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            let mut incoming = self.incoming.lock().await;
            let incoming = incoming.as_mut().ok_or(TransportError::NotConnected)?;
            match tokio::time::timeout(timeout, incoming.recv()).await {
                // Nothing in time: the connection stays open.
                Err(_) => Ok(Vec::new()),
                Ok(None) => Err(TransportError::NotConnected),
                Ok(Some(mut data)) => {
                    // A real transport keeps the rest for the next call.
                    data.truncate(max_bytes);
                    Ok(data)
                }
            }
        })
    }

    fn is_connected(&self) -> bool {
        self.answers().is_some()
    }
}

/// Makes the connector from a session's `connector_config`. Check it in full
/// here: nothing is opened yet, and an error reaches whoever asked for the
/// session.
fn build(
    session_id: &str,
    config: &Map<String, Value>,
) -> Result<TransportConnector, ConnectorError> {
    let greeting = match config.get("greeting") {
        None => "hello".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(_) => {
            let why = "greeting must be a string".to_owned();
            return Err(ConnectorError::InvalidConfig(why));
        }
    };
    let label = Label {
        session_id: session_id.to_owned(),
        kind: KIND,
        // Shown to users. Never a credential.
        upstream: vec![("greeting", greeting.clone())],
    };
    let session = move || {
        let transport = Arc::new(Shout {
            greeting: greeting.clone(),
            ..Shout::default()
        });
        let opened = Arc::clone(&transport);
        let connect = move || {
            let transport = Arc::clone(&opened);
            // A remote one would dial its host and port here.
            Box::pin(async move { transport.connect("", 0, &ConnectOptions::default()).await })
                as TransportFuture<'static, ()>
        };
        let session = TransportSession::new(transport, Box::new(connect), Options::default())?;
        Ok(Arc::new(session))
    };
    Ok(TransportConnector::new(
        label,
        InputMode::Open,
        Box::new(session),
    ))
}

/// Makes the type known to servers in this process.
pub fn install() {
    let factory = |session_id: &str, _display_name: &str, config: &Map<String, Value>| {
        Ok(Box::new(build(session_id, config)?) as Box<_>)
    };
    register(KIND, Arc::new(factory));
}

/// A server with one session of the type.
///
/// # Errors
///
/// When the configuration is refused or the address cannot be bound.
pub async fn server(options: HostedOptions) -> Result<HostedServer, Box<dyn Error>> {
    let config = r#"
        [server]
        host = "127.0.0.1"
        port = 0

        [auth]
        mode = "dev_token"

        [[sessions]]
        session_id = "loud"
        connector_type = "shout"
        input_mode = "hijack"
        greeting = "say something"
    "#;
    // A configuration may name built-in types, and those it is told of.
    let mut known = LoadOptions::default();
    known.connector_types = registered_types().into_iter().collect();
    let config = config_from_toml(config, &known)?;
    Ok(HostedServer::start(config, options).await?)
}

#[tokio::main]
#[allow(dead_code)] // the tests call `server`
async fn main() -> Result<(), Box<dyn Error>> {
    install();
    let server = server(HostedOptions::default()).await?;
    let token = server.token().ok_or("no token was issued")?;
    println!(
        "serving {}\nUTERM_TOKEN={}",
        server.base_url(),
        token.expose()
    );
    let sessions = server.sessions().clone();
    let announcing = async {
        wait_ready(&sessions).await;
        println!("session \"loud\" is ready; Ctrl-C stops");
    };
    let stop = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let (served, ()) = tokio::join!(server.serve(stop), announcing);
    Ok(served?)
}
