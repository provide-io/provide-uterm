// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A terminal server for the gateway tests, driven by the test itself.

// Reason: every test crate compiles this module and uses its own part of it.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use provide_uterm::controlchannel::*;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::{frame::coding::CloseCode, CloseFrame};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub(crate) const SOON: Duration = Duration::from_secs(10);

/// Fails the test rather than hang it.
pub(crate) async fn soon<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(SOON, future).await.expect(what)
}

pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// One WebSocket a gateway opened.
pub(crate) struct Peer {
    /// Path and query.
    pub(crate) target: String,
    ws: WebSocketStream<Box<dyn Io>>,
    decoder: Decoder,
}

pub(crate) struct Upstream {
    /// `ws://` or `wss://`, address and `/ws`.
    pub(crate) url: String,
    peers: mpsc::UnboundedReceiver<Peer>,
}

async fn accept(stream: Box<dyn Io>) -> Option<Peer> {
    let mut target = String::new();
    // Reason: the callback's error type is the library's choice.
    #[allow(clippy::result_large_err)]
    let note = |request: &Request, response: Response| {
        target = request.uri().to_string();
        Ok(response)
    };
    let ws = tokio_tungstenite::accept_hdr_async(stream, note)
        .await
        .ok()?;
    Some(Peer {
        target,
        ws,
        decoder: Decoder::new(DecoderOptions::default()),
    })
}

impl Upstream {
    pub(crate) async fn start() -> Self {
        Self::listen("ws", |stream| async {
            Some(Box::new(stream) as Box<dyn Io>)
        })
        .await
    }

    /// Behind TLS, with a certificate of its own; returns it as PEM.
    pub(crate) async fn start_tls() -> (Self, Vec<u8>) {
        let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key.into())
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let upstream = Self::listen("wss", move |stream| {
            let acceptor = acceptor.clone();
            async move {
                let stream = acceptor.accept(stream).await.ok()?;
                Some(Box::new(stream) as Box<dyn Io>)
            }
        })
        .await;
        (upstream, made.cert.pem().into_bytes())
    }

    async fn listen<F, Fut>(scheme: &str, wrap: F) -> Self
    where
        F: Fn(TcpStream) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Option<Box<dyn Io>>> + Send,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("{scheme}://{}/ws", listener.local_addr().unwrap());
        let (tx, peers) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Some(stream) = wrap(stream).await else {
                    continue;
                };
                if let Some(peer) = accept(stream).await {
                    if tx.send(peer).is_err() {
                        break;
                    }
                }
            }
        });
        Self { url, peers }
    }

    /// The next WebSocket a gateway opens.
    pub(crate) async fn peer(&mut self) -> Peer {
        soon("upstream connection", self.peers.recv())
            .await
            .unwrap()
    }
}

impl Peer {
    /// The next message, decoded; `None` once the gateway hung up.
    async fn chunks(&mut self) -> Option<Vec<Chunk>> {
        loop {
            match soon("upstream message", self.ws.next()).await {
                Some(Ok(Message::Text(text))) => return Some(self.decoder.feed(&text).unwrap()),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    /// The next message, which must be one control frame.
    pub(crate) async fn control(&mut self) -> Map<String, Value> {
        match self.chunks().await.as_deref() {
            Some([Chunk::Control(frame)]) => frame.clone(),
            other => panic!("not a control frame: {other:?}"),
        }
    }

    /// Checks the hello every connection ends its opening with.
    pub(crate) async fn hello(&mut self) {
        let want = json!({"type": "hello", "v": 1, "features": ["supports_redirect"]});
        assert_eq!(Value::Object(self.control().await), want);
    }

    /// Reads input until it is `want`.
    pub(crate) async fn expect(&mut self, want: &[u8]) {
        let mut got = Vec::new();
        while got != want {
            assert!(want.starts_with(&got), "{got:?}, not {want:?}");
            for chunk in self.chunks().await.expect("gateway hung up") {
                match chunk {
                    Chunk::Data(text) => got.extend(channel_str_to_bytes(&text)),
                    Chunk::Control(frame) | Chunk::Garbled(frame) => panic!("unexpected {frame:?}"),
                }
            }
        }
    }

    pub(crate) async fn expect_hangup(&mut self) {
        while self.chunks().await.is_some() {}
    }

    pub(crate) async fn send_message(&mut self, message: Message) {
        self.ws.send(message).await.unwrap();
    }

    pub(crate) async fn send(&mut self, output: &[u8]) {
        let text = encode_terminal_data(&ws_bytes_to_channel_str(output));
        self.send_message(Message::text(text)).await;
    }

    pub(crate) async fn send_control(&mut self, frame: Value) {
        let text = encode_control_frame(frame.as_object().unwrap());
        self.send_message(Message::text(text)).await;
    }

    /// Closes on purpose with `code`.
    pub(crate) async fn close(mut self, code: CloseCode) {
        let frame = CloseFrame {
            code,
            reason: "bye".into(),
        };
        self.ws.close(Some(frame)).await.unwrap();
        // Until the gateway has answered.
        while let Some(Ok(_)) = soon("closing handshake", self.ws.next()).await {}
    }

    /// Goes away without a word.
    pub(crate) fn drop_connection(self) {
        drop(self);
    }
}

/// Reads until the output ends in `want`, and returns all of it.
pub(crate) async fn read_until(client: &mut (impl AsyncRead + Unpin), want: &[u8]) -> Vec<u8> {
    let mut got = Vec::new();
    soon("client output", async {
        while !got.ends_with(want) {
            match client.read_u8().await {
                Ok(byte) => got.push(byte),
                Err(error) => panic!("{error} after {:?}", String::from_utf8_lossy(&got)),
            }
        }
    })
    .await;
    got
}

/// Reads until the gateway hangs up. A reset is a hangup too: the gateway may
/// leave input unread.
pub(crate) async fn read_to_hangup(client: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let mut got = Vec::new();
    let _ = soon("hangup", client.read_to_end(&mut got)).await;
    got
}
