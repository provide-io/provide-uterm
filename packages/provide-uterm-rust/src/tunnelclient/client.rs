// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The WebSocket tunnel client. Port of `provide.uterm.tunnel.client`.

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Map, Value};
use tokio::sync::{watch, Mutex};
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::{header::AUTHORIZATION, HeaderValue, Uri};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{client_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream};

use super::control::{open_terminal_frame, resize_frame};
use super::dial::{self, Stream};
use super::protocol::{
    decode_frame, encode_control, encode_frame, Frame, ProtocolError, FLAG_DATA, FLAG_EOF,
};
use crate::client::refused::why_refused;
use crate::defaults;
use crate::serverauth::ssh_key_text::without_controls;
use crate::serverauth::Route;

/// The reference's reconnect delays in seconds; the last one repeats.
pub const BACKOFF_SCHEDULE: [u64; 5] = [1, 2, 5, 10, 30];
/// How long the server has to answer a goodbye.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// Between two looks at whether a connection is still there.
const LOOK_INTERVAL: Duration = Duration::from_millis(400);
/// Largest message accepted from the server (the reference client's limit).
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;
/// Largest message the client sends.
pub const MAX_SEND_BYTES: usize = 16 << 20;
/// Largest inbound limit a caller may configure.
const MAX_MESSAGE_CEILING: usize = 64 << 20;

/// Errors from the tunnel client.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// No connection: never connected, closed or lost.
    #[error("not connected")]
    NotConnected,
    /// The URL is not an absolute `ws://` or `wss://` URL.
    #[error("tunnel URL must be an absolute ws:// or wss:// URL")]
    InvalidUrl,
    /// The token cannot be carried in a header.
    #[error("token is not a valid header value")]
    InvalidToken,
    /// A connection option is out of range.
    #[error("invalid client option: {0}")]
    InvalidOption(&'static str),
    /// An operation took longer than its bound.
    #[error("{0} timed out")]
    Timeout(&'static str),
    /// A message to send is larger than [`MAX_SEND_BYTES`].
    #[error("message exceeds {MAX_SEND_BYTES} bytes")]
    TooLarge,
    /// The server closed the connection.
    #[error("connection closed by the server (code {code:?}): {reason}")]
    Closed {
        /// The close code, when one was sent.
        code: Option<u16>,
        /// The close reason.
        reason: String,
    },
    /// The server did not open the connection.
    #[error("the server does not open the tunnel: {0}")]
    Refused(String),
    /// A text message holds a character outside latin-1.
    #[error("text frame is not latin-1")]
    NotLatin1,
    /// The egress proxy did not let the connection through.
    #[error("egress proxy: {0}")]
    Proxy(String),
    /// A malformed frame.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// The native trust store holds no usable certificate.
    #[error("cannot build the TLS configuration: {0}")]
    Tls(String),
    /// The WebSocket handshake or stream failed.
    #[error(transparent)]
    Transport(#[from] Box<tungstenite::Error>),
}

/// The server has ended a tunnel that was up.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct TunnelEnded {
    /// What it said when it did, fit to be shown; often nothing at all.
    pub why: String,
}

impl fmt::Display for TunnelEnded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server has ended the tunnel")?;
        if self.why.is_empty() {
            return Ok(());
        }
        write!(f, ": {}", self.why)
    }
}

type Result<T> = std::result::Result<T, ClientError>;

/// Time and size bounds of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientOptions {
    /// Bound on TCP, TLS and the upgrade together.
    pub open_timeout: Duration,
    /// Bound on one send.
    pub write_timeout: Duration,
    /// Bound on ending the connection, with all that this takes.
    pub close_timeout: Duration,
    /// Silence after which a waiting receive pings the server.
    pub ping_interval: Duration,
    /// Silence after a ping that ends the connection.
    pub ping_timeout: Duration,
    /// Largest inbound message.
    pub max_message_bytes: usize,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            open_timeout: Duration::from_secs_f64(defaults::WS_OPEN_TIMEOUT),
            write_timeout: Duration::from_secs_f64(defaults::WS_OPEN_TIMEOUT),
            close_timeout: CLOSE_TIMEOUT,
            ping_interval: Duration::from_secs(defaults::WS_PING_INTERVAL),
            ping_timeout: Duration::from_secs(defaults::WS_PING_TIMEOUT),
            max_message_bytes: MAX_MESSAGE_BYTES,
        }
    }
}

impl ClientOptions {
    fn validate(&self) -> Result<()> {
        let day = Duration::from_secs(86_400);
        for (name, value) in [
            ("open_timeout", self.open_timeout),
            ("write_timeout", self.write_timeout),
            ("close_timeout", self.close_timeout),
            ("ping_interval", self.ping_interval),
            ("ping_timeout", self.ping_timeout),
        ] {
            if value.is_zero() || value > day {
                return Err(ClientError::InvalidOption(name));
            }
        }
        if self.max_message_bytes < 2 || self.max_message_bytes > MAX_MESSAGE_CEILING {
            return Err(ClientError::InvalidOption("max_message_bytes"));
        }
        Ok(())
    }
}

type Ws = WebSocketStream<MaybeTlsStream<Box<dyn Stream>>>;

struct Reader {
    stream: SplitStream<Ws>,
    last_heard: Instant,
    pinged: Option<Instant>,
}

/// A tunnel connection. One task may receive while others send.
pub struct Client {
    url: String,
    authorization: Option<HeaderValue>,
    secure: bool,
    host: String,
    port: u16,
    /// How to get there, whatever the host resolves to.
    route: Option<Route>,
    options: ClientOptions,
    backoff: Vec<Duration>,
    writer: Mutex<Option<SplitSink<Ws, Message>>>,
    reader: Mutex<Option<Reader>>,
    /// Bumped by `connect` and `close` to release a waiting receive.
    epoch: watch::Sender<u64>,
    connected: AtomicBool,
    /// What the server said when it closed the connection.
    why: std::sync::Mutex<String>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Neither the token nor the URL, which may carry one.
        f.debug_struct("Client")
            .field("secure", &self.secure)
            .field("connected", &self.connected())
            .finish_non_exhaustive()
    }
}

fn tls_connector() -> Result<Connector> {
    // One TLS configuration for the crate: the platform verifier over the
    // aws-lc-rs provider, shared with the consumer client.
    let config =
        crate::client::wsconn::tls_config().map_err(|e| ClientError::Tls(e.to_string()))?;
    Ok(Connector::Rustls(config))
}

fn latin1(text: &str) -> Result<Vec<u8>> {
    text.chars()
        .map(|c| u8::try_from(c).map_err(|_| ClientError::NotLatin1))
        .collect()
}

impl Client {
    /// A client for `url`, authenticating with a bearer `token` (none when
    /// empty). Certificates are always verified.
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidUrl`] or [`ClientError::InvalidToken`].
    pub fn new(url: &str, token: &str) -> Result<Self> {
        let uri: Uri = url.parse().map_err(|_| ClientError::InvalidUrl)?;
        let secure = match uri.scheme_str() {
            Some("ws") => false,
            Some("wss") => true,
            _ => return Err(ClientError::InvalidUrl),
        };
        let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
        let host = uri.host().filter(|host| !host.is_empty());
        let host = host.ok_or(ClientError::InvalidUrl)?.to_owned();
        let authorization = if token.is_empty() {
            None
        } else {
            let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| ClientError::InvalidToken)?;
            value.set_sensitive(true);
            Some(value)
        };
        Ok(Self {
            url: url.to_owned(),
            authorization,
            secure,
            host,
            port,
            route: None,
            options: ClientOptions::default(),
            backoff: BACKOFF_SCHEDULE.map(Duration::from_secs).to_vec(),
            writer: Mutex::new(None),
            reader: Mutex::new(None),
            epoch: watch::Sender::new(0),
            connected: AtomicBool::new(false),
            why: std::sync::Mutex::default(),
        })
    }

    /// Connects along `route`, which was found for the same URL and checked,
    /// instead of resolving the name in it. The certificate is still checked
    /// for that name.
    #[must_use]
    pub(crate) fn along(mut self, route: Route) -> Self {
        self.route = Some(route);
        self
    }

    /// The way it connects along, if it was given one.
    #[cfg(all(test, unix))]
    pub(crate) fn route(&self) -> Option<&Route> {
        self.route.as_ref()
    }

    /// Replaces the connection bounds.
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidOption`] for a zero or oversized bound.
    pub fn with_options(mut self, options: ClientOptions) -> Result<Self> {
        options.validate()?;
        self.options = options;
        Ok(self)
    }

    /// Replaces the reconnect delays.
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidOption`] for an empty schedule.
    pub fn with_backoff(mut self, schedule: Vec<Duration>) -> Result<Self> {
        if schedule.is_empty() {
            return Err(ClientError::InvalidOption("backoff"));
        }
        self.backoff = schedule;
        Ok(self)
    }

    /// The delay before reconnect attempt `attempt` (from zero).
    #[must_use]
    pub fn backoff_delay(&self, attempt: usize) -> Duration {
        self.backoff
            .get(attempt)
            .or(self.backoff.last())
            .copied()
            .unwrap_or_default()
    }

    /// Whether the client holds an open connection.
    #[must_use]
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Opens the connection, replacing any earlier one.
    ///
    /// # Errors
    ///
    /// [`ClientError`] if the server cannot be reached or refuses the upgrade.
    pub async fn connect(&self) -> Result<()> {
        let mut request = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|_| ClientError::InvalidUrl)?;
        if let Some(value) = &self.authorization {
            request.headers_mut().insert(AUTHORIZATION, value.clone());
        }
        let connector = if self.secure {
            tls_connector()?
        } else {
            Connector::Plain
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(self.options.max_message_bytes))
            .max_frame_size(Some(self.options.max_message_bytes));
        // Boxed: the TLS handshake state is large.
        let open = Box::pin(async {
            let stream = match &self.route {
                Some(route) => dial::along(route).await?,
                None => dial::straight(&self.host, self.port).await?,
            };
            client_async_tls_with_config(request, stream, Some(config), Some(connector))
                .await
                .map_err(|error| match error {
                    tungstenite::Error::Http(answer) => ClientError::Refused(why_refused(&answer)),
                    error => ClientError::Transport(Box::new(error)),
                })
        });
        let (socket, _) = timeout(self.options.open_timeout, open)
            .await
            .map_err(|_| ClientError::Timeout("connect"))??;
        self.why().clear();
        let (sink, stream) = socket.split();
        self.epoch.send_modify(|e| *e = e.wrapping_add(1));
        *self.writer.lock().await = Some(sink);
        *self.reader.lock().await = Some(Reader {
            stream,
            last_heard: Instant::now(),
            pinged: None,
        });
        self.connected.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Closes the connection. Safe to call when not connected.
    pub async fn close(&self) {
        // The peer may be gone, or take nothing any more: closing is best effort.
        let _ = timeout(self.options.close_timeout, self.say_goodbye()).await;
        self.connected.store(false, Ordering::SeqCst);
        self.epoch.send_modify(|e| *e = e.wrapping_add(1));
        // Nothing is left of it, however far that came.
        let let_go = async {
            *self.reader.lock().await = None;
            *self.writer.lock().await = None;
        };
        let _ = timeout(self.options.close_timeout, let_go).await;
    }

    async fn say_goodbye(&self) {
        let sink = self.writer.lock().await.take();
        self.connected.store(false, Ordering::SeqCst);
        if let Some(mut sink) = sink {
            let goodbye = Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }));
            let _ = sink.send(goodbye).await;
        }
        self.epoch.send_modify(|e| *e = e.wrapping_add(1));
        if let Some(mut reader) = self.reader.lock().await.take() {
            // Up to the server's answering close frame; the TCP close that
            // follows it is not worth waiting for.
            while let Some(Ok(message)) = reader.stream.next().await {
                if message.is_close() {
                    break;
                }
            }
        }
    }

    /// Writes one message. A failed or overdue write ends the connection.
    async fn send_message(&self, message: Message) -> Result<()> {
        let mut writer = self.writer.lock().await;
        let sink = writer.as_mut().ok_or(ClientError::NotConnected)?;
        let result = match timeout(self.options.write_timeout, sink.send(message)).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => Err(ClientError::Transport(Box::new(e))),
            Err(_) => Err(ClientError::Timeout("send")),
        };
        *writer = None;
        self.connected.store(false, Ordering::SeqCst);
        result
    }

    /// Sends an already-framed payload.
    ///
    /// # Errors
    ///
    /// [`ClientError`] if not connected, too large or the write fails.
    pub async fn send_raw(&self, data: Vec<u8>) -> Result<()> {
        if data.len() > MAX_SEND_BYTES {
            return Err(ClientError::TooLarge);
        }
        self.send_message(Message::Binary(data.into())).await
    }

    /// Sends a data frame on `channel`.
    ///
    /// # Errors
    ///
    /// As [`Client::send_raw`].
    pub async fn send_data(&self, data: &[u8], channel: u8) -> Result<()> {
        self.send_raw(encode_frame(channel, data, FLAG_DATA)).await
    }

    /// Sends an end-of-file frame on `channel`.
    ///
    /// # Errors
    ///
    /// As [`Client::send_raw`].
    pub async fn send_eof(&self, channel: u8) -> Result<()> {
        self.send_raw(encode_frame(channel, &[], FLAG_EOF)).await
    }

    /// Sends a control message.
    ///
    /// # Errors
    ///
    /// As [`Client::send_raw`], and [`ProtocolError::MissingType`].
    pub async fn send_control(&self, msg: &Map<String, Value>) -> Result<()> {
        self.send_raw(encode_control(msg)?).await
    }

    /// Opens the terminal channel.
    ///
    /// # Errors
    ///
    /// As [`Client::send_raw`].
    pub async fn open_terminal(&self, cols: u16, rows: u16) -> Result<()> {
        self.send_raw(open_terminal_frame(cols, rows)).await
    }

    /// Reports a terminal resize.
    ///
    /// # Errors
    ///
    /// As [`Client::send_raw`].
    pub async fn send_resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.send_raw(resize_frame(cols, rows)).await
    }

    /// The next message's bytes and whether it was a text frame. Safe to
    /// cancel.
    ///
    /// # Errors
    ///
    /// [`ClientError`] once the connection is closed, lost or silent.
    pub async fn recv_message(&self) -> Result<(bool, Vec<u8>)> {
        let mut epoch = self.epoch.subscribe();
        let mut guard = self.reader.lock().await;
        loop {
            let reader = guard.as_mut().ok_or(ClientError::NotConnected)?;
            let deadline = match reader.pinged {
                Some(at) => at + self.options.ping_timeout,
                None => reader.last_heard + self.options.ping_interval,
            };
            let next = tokio::select! {
                _ = epoch.changed() => return Err(ClientError::NotConnected),
                next = timeout_at(deadline, reader.stream.next()) => next,
            };
            let Ok(next) = next else {
                if reader.pinged.is_some() {
                    break self.lost(&mut guard, ClientError::Timeout("keepalive"));
                }
                reader.pinged = Some(Instant::now());
                self.send_message(Message::Ping(Vec::new().into())).await?;
                continue;
            };
            reader.last_heard = Instant::now();
            reader.pinged = None;
            match next {
                Some(Ok(Message::Binary(data))) => break Ok((false, data.into())),
                Some(Ok(Message::Text(text))) => break Ok((true, text.as_bytes().to_vec())),
                Some(Ok(Message::Close(frame))) => {
                    let (code, reason) = frame.map_or((None, String::new()), |f| {
                        (Some(u16::from(f.code)), f.reason.as_str().to_owned())
                    });
                    reason.clone_into(&mut self.why());
                    // Send the queued answering close before dropping.
                    if let Some(sink) = self.writer.lock().await.as_mut() {
                        let _ = timeout(self.options.close_timeout, sink.flush()).await;
                    }
                    break self.lost(&mut guard, ClientError::Closed { code, reason });
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    break self.lost(&mut guard, ClientError::Transport(Box::new(e)));
                }
                None => break self.lost(&mut guard, ClientError::NotConnected),
            }
        }
    }

    /// Waits for `work`, or for the loss of the connection, which nobody else
    /// notices while nothing is received. Then it returns `None`.
    pub(super) async fn while_connected<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let is_lost = async {
            loop {
                tokio::time::sleep(LOOK_INTERVAL).await;
                // Whoever is gone answers the first with a reset, and the next fails.
                let ping = Message::Ping(Vec::new().into());
                if self.send_message(ping).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            biased;
            done = work => Some(done),
            () = is_lost => None,
        }
    }

    fn why(&self) -> MutexGuard<'_, String> {
        self.why.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why there is no connection any more.
    ///
    /// Whoever could not send learns it here: what the server said last may not
    /// have been read yet.
    pub async fn ended(&self) -> TunnelEnded {
        if !self.connected() {
            let rest = async { while self.recv_message().await.is_ok() {} };
            let _ = timeout(self.options.close_timeout, rest).await;
        }
        // It is shown in a terminal, and it is not this program that wrote it.
        let why = without_controls(&self.why()).trim().to_owned();
        TunnelEnded { why }
    }

    fn lost<T>(&self, reader: &mut Option<Reader>, error: ClientError) -> Result<T> {
        *reader = None;
        self.connected.store(false, Ordering::SeqCst);
        Err(error)
    }

    /// The next message's bytes, undecoded.
    ///
    /// # Errors
    ///
    /// As [`Client::recv_message`].
    pub async fn recv_raw(&self) -> Result<Vec<u8>> {
        Ok(self.recv_message().await?.1)
    }

    /// The next frame. A text message is read as latin-1, as the reference
    /// reads it.
    ///
    /// # Errors
    ///
    /// As [`Client::recv_message`], and for a malformed frame.
    pub async fn recv(&self) -> Result<Frame> {
        let (is_text, data) = self.recv_message().await?;
        let data = if is_text {
            latin1(&String::from_utf8_lossy(&data))?
        } else {
            data
        };
        Ok(decode_frame(&data)?)
    }

    /// Reconnects on the backoff schedule, waiting before each attempt.
    /// `max_attempts` of zero means no limit. Cancel by dropping the future.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotConnected`] when every attempt failed.
    pub async fn reconnect_loop(&self, max_attempts: u32) -> Result<()> {
        let limit = if max_attempts == 0 {
            u32::MAX
        } else {
            max_attempts
        };
        for attempt in 0..limit {
            let delay = self.backoff_delay(usize::try_from(attempt).unwrap_or(usize::MAX));
            tokio::time::sleep(delay).await;
            match self.connect().await {
                Ok(()) => return Ok(()),
                Err(e) => provide_telemetry::get_logger(Some("uterm.tunnelclient"))
                    .warn(&format!("reconnect attempt failed: {e}")),
            }
        }
        Err(ClientError::NotConnected)
    }
}
