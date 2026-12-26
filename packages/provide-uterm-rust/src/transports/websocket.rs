// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! WebSocket client (port of `transports/websocket.go`).

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use provide_telemetry::get_logger;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::{Error as WsError, ProtocolError};
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream};

use super::close::{
    close_from_ws_frames, CloseInitiator, TransportClose, TransportClosedError, WsCloseFrame,
};
use super::error::TransportError;
use super::net::{dial, lock, raised, within, CloseSignal, Deadline, SendFailure};
use super::options::{
    validate_max_bytes, validate_target, BinaryEncoding, ConnectOptions, TextEncoding, WsOptions,
    MAX_MESSAGE_BYTES_LIMIT,
};
use super::ws_tls::client_config;
use super::{ConnectionTransport, TransportFuture};
use crate::pycompat::bare_url;
use crate::wsalive::{unanswered, Alive};

/// Status codes from RFC 6455, section 7.4.1.
const CLOSE_NORMAL: u16 = 1000;
const CLOSE_PROTOCOL_ERROR: u16 = 1002;
const CLOSE_NO_STATUS: u16 = 1005;
const CLOSE_INVALID_DATA: u16 = 1007;
const CLOSE_TOO_BIG: u16 = 1009;
const HTTP_PORT: u16 = 80;
const HTTPS_PORT: u16 = 443;

/// Bound on writing this side's close frame.
const CLOSE_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the reader stays after a close so the closing handshake can
/// finish. Dropping the socket at once could reset the connection before the
/// peer has read the close frame.
const CLOSE_LINGER: Duration = Duration::from_secs(2);
const NO_CLOSE_FRAMES: &str = "no close frame received or sent";
const LOGGER: &str = "uterm.transports.websocket";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// WebSocket client implementing [`ConnectionTransport`].
///
/// A background task reads whole messages, so pings are answered and a close
/// is noticed between calls to `receive`. `max_bytes` is advisory: each
/// `receive` returns one whole message, whose size
/// [`WsOptions::max_message_bytes`] bounds. HTTP redirects are not followed.
#[derive(Default)]
pub struct WebSocketTransport {
    connection: Mutex<Option<Arc<Connection>>>,
}

/// The payload of one message, decoded, and its size on the wire.
struct Payload {
    data: Vec<u8>,
    wire_bytes: usize,
}

struct Connection {
    peer_ip: Option<IpAddr>,
    shared: Arc<Shared>,
    messages: AsyncMutex<mpsc::Receiver<Payload>>,
    received_bytes: Option<Arc<AtomicU64>>,
    failed: SendFailure,
    /// Tells the reader task to stop; so does dropping it.
    quit: watch::Sender<bool>,
    send_binary: bool,
    write_timeout: Duration,
}

/// What the reader task and the transport both use.
struct Shared {
    sink: AsyncMutex<SplitSink<Alive<Socket>, Message>>,
    over: CloseSignal,
    /// The close frame this side sent first, if it did.
    sent: Mutex<Option<WsCloseFrame>>,
}

impl Shared {
    /// Sends a close frame, recording it first so that the close it leads to
    /// is attributed to this side.
    async fn close(&self, code: u16, reason: &str) {
        lock(&self.sent).get_or_insert_with(|| WsCloseFrame {
            code,
            reason: reason.to_owned(),
        });
        let frame = CloseFrame {
            code: CloseCode::from(code),
            reason: reason.to_owned().into(),
        };
        let write = async {
            // A peer that is already gone needs no farewell.
            let _ = self
                .sink
                .lock()
                .await
                .send(Message::Close(Some(frame)))
                .await;
        };
        let _ = Deadline::after(CLOSE_WRITE_TIMEOUT).limit(write).await;
    }

    /// Attributes the end of the stream, given the close frame received.
    fn attribute(&self, received: Option<&WsCloseFrame>, detail: &str) -> TransportClose {
        let sent = lock(&self.sent).clone();
        close_from_ws_frames(received, sent.as_ref(), sent.is_none(), detail)
    }
}

/// Why the reader stopped.
enum Stop {
    /// `disconnect`, or the transport was dropped.
    Quit,
    /// The peer's close frame arrived.
    Closed(WsCloseFrame),
    /// The peer broke the protocol or a limit, which this code reports.
    Violation(u16, WsError),
    /// The peer did not answer, and was sent this close frame.
    Unanswered(WsCloseFrame),
    /// The connection went away without a close frame.
    Lost(String),
}

fn stop_from_error(error: WsError) -> Stop {
    if let Some((code, reason)) = unanswered(&error) {
        return Stop::Unanswered(WsCloseFrame { code, reason });
    }
    match error {
        WsError::Capacity(_) => Stop::Violation(CLOSE_TOO_BIG, error),
        WsError::Utf8(_) => Stop::Violation(CLOSE_INVALID_DATA, error),
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
            Stop::Lost(NO_CLOSE_FRAMES.to_owned())
        }
        WsError::Protocol(_) => Stop::Violation(CLOSE_PROTOCOL_ERROR, error),
        other => Stop::Lost(other.to_string()),
    }
}

/// Reads messages until the connection or the transport is over, then records
/// how it ended.
async fn read_loop(
    mut stream: SplitStream<Alive<Socket>>,
    shared: Arc<Shared>,
    messages: mpsc::Sender<Payload>,
    mut quit: watch::Receiver<bool>,
    (text_encoding, binary_encoding): (TextEncoding, BinaryEncoding),
) {
    let stop = loop {
        let item = tokio::select! {
            biased;
            () = raised(&mut quit) => break Stop::Quit,
            item = stream.next() => item,
        };
        let payload = match item {
            Some(Ok(Message::Text(text))) => Payload {
                data: text_encoding.encode(text.as_str()),
                wire_bytes: text.len(),
            },
            Some(Ok(Message::Binary(data))) => Payload {
                data: binary_encoding.decode(&data),
                wire_bytes: data.len(),
            },
            Some(Ok(Message::Close(frame))) => {
                break Stop::Closed(frame.map_or(
                    WsCloseFrame {
                        code: CLOSE_NO_STATUS,
                        reason: String::new(),
                    },
                    |frame| WsCloseFrame {
                        code: frame.code.into(),
                        reason: frame.reason.as_str().to_owned(),
                    },
                ));
            }
            // Tungstenite answers pings itself.
            Some(Ok(_)) => continue,
            Some(Err(error)) => break stop_from_error(error),
            None => break Stop::Lost(NO_CLOSE_FRAMES.to_owned()),
        };
        tokio::select! {
            biased;
            () = raised(&mut quit) => break Stop::Quit,
            delivered = messages.send(payload) => {
                if delivered.is_err() {
                    break Stop::Quit;
                }
            }
        }
    };

    let close = match &stop {
        Stop::Quit => shared.attribute(None, ""),
        Stop::Closed(frame) => {
            shared.attribute(Some(frame), &format!("received close frame {}", frame.code))
        }
        Stop::Violation(code, error) => {
            shared.close(*code, "").await;
            shared.attribute(None, &error.to_string())
        }
        Stop::Unanswered(frame) => {
            lock(&shared.sent).get_or_insert_with(|| frame.clone());
            shared.attribute(None, &frame.reason)
        }
        Stop::Lost(detail) => shared.attribute(None, detail),
    };
    shared.over.raise(close);
    drop(messages);

    // A transport dropped without `disconnect` said nothing, so there is no
    // answer to wait for.
    let said_goodbye = lock(&shared.sent).is_some();
    if matches!(stop, Stop::Closed(_)) || said_goodbye {
        let drain = async { while let Some(Ok(_)) = stream.next().await {} };
        let _ = Deadline::after(CLOSE_LINGER).limit(drain).await;
    }
}

/// Builds the handshake request.
fn handshake_request(url: &str, options: &WsOptions) -> Result<Request, TransportError> {
    let mut request = url
        .into_client_request()
        .map_err(|_| TransportError::invalid("ws.url", "not a valid WebSocket URL"))?;
    let headers = request.headers_mut();
    // As the Go port and Python do, a caller's header replaces a default one;
    // repeated names of the caller's own are all sent.
    let extra = options.parsed_headers()?;
    for (name, _) in &extra {
        headers.remove(name);
    }
    for (name, value) in extra {
        if name == "origin" {
            headers.insert(name, value);
        } else {
            headers.append(name, value);
        }
    }
    Ok(request)
}

async fn open(
    url: &str,
    target: &str,
    options: &WsOptions,
) -> Result<(Socket, Option<IpAddr>), TransportError> {
    let request = handshake_request(url, options)?;
    let uri = request.uri();
    let secure = uri.scheme_str() == Some("wss");
    let host = uri.host().unwrap_or_default();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .to_owned();
    let port = uri
        .port_u16()
        .unwrap_or(if secure { HTTPS_PORT } else { HTTP_PORT });
    validate_target(&host, port)?;

    let connector = if secure {
        let pem = options.extra_roots_pem.clone();
        let config = tokio::task::spawn_blocking(move || client_config(&pem))
            .await
            .map_err(|error| TransportError::Other(format!("tls setup: {error}")))??;
        Connector::Rustls(config)
    } else {
        Connector::Plain
    };
    let limits = WebSocketConfig::default()
        .max_message_size(Some(options.max_message_bytes))
        .max_frame_size(Some(options.max_message_bytes));
    let stream = dial(&host, port, target).await?;
    let peer_ip = stream.peer_addr().ok().map(|addr| addr.ip());
    client_async_tls_with_config(request, stream, Some(limits), Some(connector))
        .await
        .map(|(socket, _response)| (socket, peer_ip))
        .map_err(|error| TransportError::Connect {
            target: target.to_owned(),
            source: error.into(),
        })
}

impl WebSocketTransport {
    /// An unconnected transport.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The address the connection reached, `None` when not connected.
    #[must_use]
    pub fn peer_ip(&self) -> Option<IpAddr> {
        lock(&self.connection).as_ref().and_then(|c| c.peer_ip)
    }

    fn current(&self) -> Result<Arc<Connection>, TransportError> {
        lock(&self.connection)
            .clone()
            .ok_or(TransportError::NotConnected)
    }

    /// Reports `close`, dropping `connection` unless a newer one replaced it.
    fn closed(&self, connection: &Arc<Connection>, close: TransportClose) -> TransportClosedError {
        let mut slot = lock(&self.connection);
        if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, connection)) {
            *slot = None;
        }
        connection.quit.send_replace(true);
        TransportClosedError::new("Connection closed", close)
    }

    /// The connection, unless a send has already failed on it.
    fn writable(&self) -> Result<Arc<Connection>, TransportError> {
        let connection = self.current()?;
        if connection.failed.is_noted() {
            return Err(TransportError::NotConnected);
        }
        Ok(connection)
    }

    /// Sends one message. After a failure what the peer said last can still be
    /// received.
    async fn send_message(&self, data: &[u8]) -> Result<(), TransportError> {
        let connection = self.writable()?;
        if data.len() > MAX_MESSAGE_BYTES_LIMIT {
            return Err(TransportError::invalid(
                "data",
                format!("longer than {MAX_MESSAGE_BYTES_LIMIT} bytes"),
            ));
        }
        let shared = &connection.shared;
        let failed = |close: TransportClose| {
            connection.failed.note(close.clone());
            TransportClosedError::new("Connection closed", close)
        };
        let message = if connection.send_binary {
            Message::Binary(data.to_vec().into())
        } else {
            // A TEXT frame must hold UTF-8; anything else is replaced.
            Message::Text(String::from_utf8_lossy(data).as_ref().into())
        };
        let write = async { shared.sink.lock().await.send(message).await };
        let written = tokio::select! {
            biased;
            close = shared.over.wait() => return Err(failed(close).into()),
            written = Deadline::after(connection.write_timeout).limit(write) => written,
        };
        match written {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => {
                let close = shared.over.get().unwrap_or_else(|| {
                    TransportClose::new(CloseInitiator::Unknown).with_detail(error.to_string())
                });
                Err(failed(close).with_source(error).into())
            }
            None => {
                let close = TransportClose::new(CloseInitiator::Local).with_reason("write timeout");
                Err(failed(close).into())
            }
        }
    }

    async fn receive_message(&self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        let connection = self.current()?;
        let next = async { connection.messages.lock().await.recv().await };
        let next = async {
            tokio::select! {
                biased;
                close = connection.failed.given_up() => Err(close),
                next = next => match next {
                    Some(payload) => Ok(payload),
                    None => Err(connection.shared.over.wait().await),
                },
            }
        };
        match Deadline::after(timeout).limit(next).await {
            None => Ok(Vec::new()),
            Some(Ok(payload)) => {
                if let Some(total) = &connection.received_bytes {
                    let size = u64::try_from(payload.wire_bytes).unwrap_or(u64::MAX);
                    total.fetch_add(size, Ordering::Relaxed);
                }
                Ok(payload.data)
            }
            Some(Err(close)) => Err(self.closed(&connection, close).into()),
        }
    }
}

impl ConnectionTransport for WebSocketTransport {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            options.validate()?;
            options.ws.validate()?;
            if !options.ws.has_url() {
                validate_target(host, port)?;
            }
            self.disconnect().await?;
            let url = options.ws.target_url(host, port);
            let target = bare_url(&url);
            let (socket, peer_ip) = within(
                options.timeout,
                &target,
                Box::pin(open(&url, &target, &options.ws)),
            )
            .await?;

            let (sink, stream) = Alive::new(socket).split();
            let shared = Arc::new(Shared {
                sink: AsyncMutex::new(sink),
                over: CloseSignal::default(),
                sent: Mutex::new(None),
            });
            // One message read ahead: enough to notice a close, and a bound
            // on what a peer can make this side hold.
            let (deliver, messages) = mpsc::channel(1);
            let quit = watch::Sender::new(false);
            tokio::spawn(read_loop(
                stream,
                Arc::clone(&shared),
                deliver,
                quit.subscribe(),
                (options.ws.text_encoding, options.ws.binary_encoding),
            ));
            let connection = Arc::new(Connection {
                peer_ip,
                shared,
                messages: AsyncMutex::new(messages),
                received_bytes: options.ws.received_bytes.clone(),
                failed: SendFailure::default(),
                quit,
                send_binary: options.ws.send_binary,
                write_timeout: options.write_timeout,
            });
            let previous = lock(&self.connection).replace(connection);
            if let Some(previous) = previous {
                previous.quit.send_replace(true);
            }
            get_logger(Some(LOGGER)).debug(&format!("WebSocketTransport connected to {target}"));
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            let Some(connection) = lock(&self.connection).take() else {
                return Ok(());
            };
            let shared = &connection.shared;
            if shared.over.get().is_none() {
                // Recorded before the reader is stopped and before a blocked
                // send lets go of the socket, so both report a local close.
                lock(&shared.sent).get_or_insert(WsCloseFrame {
                    code: CLOSE_NORMAL,
                    reason: String::new(),
                });
                connection.quit.send_replace(true);
                shared.close(CLOSE_NORMAL, "").await;
            }
            connection.quit.send_replace(true);
            get_logger(Some(LOGGER)).debug("WebSocketTransport disconnected");
            Ok(())
        })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(self.send_message(data))
    }

    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            validate_max_bytes(max_bytes)?;
            self.receive_message(timeout).await
        })
    }

    fn is_connected(&self) -> bool {
        self.writable().is_ok_and(|c| c.shared.over.get().is_none())
    }
}

#[cfg(test)]
#[path = "tests/websocket.rs"]
mod tests;
