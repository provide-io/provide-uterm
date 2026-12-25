// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One client's session: its input and output pumped through an upstream
//! WebSocket, and the WebSocket replaced when it drops or redirects.

use std::borrow::Cow;
use std::future::{pending, Future};
use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use provide_telemetry::get_logger;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use super::control::{
    apply_redirect, hello_frame, normalize_crlf, ResumeToken, UpstreamDecoder, UpstreamEvent,
};
use super::dial::dial;
use super::iac::IacNegotiator;
use super::token_file::TokenFile;
use super::{GatewayLimits, UpstreamOptions, LOGGER};
use crate::colors::{apply_color_mode_bytes, ColorMode};
use crate::controlchannel::{encode_terminal_data, ws_bytes_to_channel_str};

/// Read size for a client's input.
pub(super) const READ_BYTES: usize = 4096;
/// How long the closing handshake of a WebSocket may take.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
const NORMAL_CLOSURE: u16 = 1000;

const RECONNECTING: &[u8] = b"\x1b7\x1b[999;1H\x1b[2;36m* reconnecting...\x1b[0m\x1b8";
const RESUMED: &[u8] = b"\r\n[Session resumed]\r\n";

/// The client's input. A cancelled read loses nothing.
pub(super) trait ClientReader: Send {
    /// The next bytes, never empty; `None` once the client is gone.
    fn read(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
}

/// Where the client's output goes.
pub(super) trait ClientWriter: Send {
    fn write(&mut self, data: Vec<u8>) -> impl Future<Output = io::Result<()>> + Send;
}

/// A byte stream as a client.
pub(super) struct Bytestream<T>(pub(super) T);

impl<T: AsyncRead + Send + Unpin> ClientReader for Bytestream<T> {
    async fn read(&mut self) -> Option<Vec<u8>> {
        let mut data = Vec::with_capacity(READ_BYTES);
        match self.0.read_buf(&mut data).await {
            Ok(n) if n > 0 => Some(data),
            _ => None,
        }
    }
}

impl<T: AsyncWrite + Send + Unpin> ClientWriter for Bytestream<T> {
    async fn write(&mut self, data: Vec<u8>) -> io::Result<()> {
        self.0.write_all(&data).await?;
        self.0.flush().await
    }
}

/// How a client talks, telnet or raw as SSH carries it.
pub(super) enum Protocol {
    Raw,
    Telnet(IacNegotiator),
}

/// The reading side, which outlives any one WebSocket.
struct Input<R> {
    reader: R,
    protocol: Protocol,
    /// Read while no WebSocket was there to take it.
    held: Option<Vec<u8>>,
    gone: bool,
}

impl<R: ClientReader> Input<R> {
    async fn next(&mut self) -> Option<Vec<u8>> {
        if let Some(data) = self.held.take() {
            return Some(data);
        }
        if self.gone {
            return None;
        }
        let data = self.reader.read().await;
        self.gone = data.is_none();
        data
    }

    /// Waits for the client to go away. Looks no further than one read ahead,
    /// so it does not notice while input is held.
    async fn wait_gone(&mut self) {
        if self.held.is_none() {
            self.held = self.next().await;
            if self.gone {
                return;
            }
        }
        pending::<()>().await;
    }
}

/// The writing side, shared by both directions: telnet answers its client while
/// output is on its way.
struct Output<W> {
    writer: AsyncMutex<W>,
    telnet: bool,
    color_mode: ColorMode,
    timeout: Duration,
}

impl<W: ClientWriter> Output<W> {
    async fn write(&self, data: Vec<u8>) -> Result<(), End> {
        if data.is_empty() {
            return Ok(());
        }
        let write = async { self.writer.lock().await.write(data).await };
        match tokio::time::timeout(self.timeout, write).await {
            Ok(Ok(())) => Ok(()),
            // A client that does not read is as good as gone.
            _ => Err(End::ClientGone),
        }
    }

    /// Terminal output, as this client wants it.
    async fn write_terminal(&self, raw: &[u8]) -> Result<(), End> {
        let raw = if self.telnet {
            Cow::Owned(normalize_crlf(raw))
        } else {
            Cow::Borrowed(raw)
        };
        self.write(apply_color_mode_bytes(&raw, self.color_mode).into_owned())
            .await
    }
}

/// When the session last carried a byte.
struct Activity {
    last: Mutex<Instant>,
    timeout: Duration,
}

impl Activity {
    fn new(timeout: Duration) -> Self {
        Self {
            last: Mutex::new(Instant::now()),
            timeout,
        }
    }

    fn touch(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    async fn expired(&self) {
        loop {
            let last = *self.last.lock().unwrap_or_else(PoisonError::into_inner);
            let deadline = last + self.timeout;
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep_until(deadline).await;
        }
    }
}

/// Why one WebSocket is done with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum End {
    /// The client left, or no longer reads.
    ClientGone,
    /// Nothing happened for too long.
    Idle,
    /// The upstream sends the client elsewhere.
    Redirect(String),
    /// The WebSocket closed, with this code if it said so, or never opened.
    Closed(Option<u16>),
}

/// What the session loop drives.
pub(super) trait SessionIo: Send {
    /// Runs one WebSocket to its end.
    fn pump(&mut self, url: &str) -> impl Future<Output = End> + Send;
    /// Tells the client, then waits `delay`. `false` when the client leaves.
    fn reconnecting(&mut self, delay: Duration) -> impl Future<Output = bool> + Send;
}

/// Runs a session to its end: reconnects a WebSocket that drops, follows a
/// redirect at once, and stops when the client leaves, the upstream closes on
/// purpose or either budget is spent.
pub(super) async fn run_session<S: SessionIo>(io: &mut S, url: &str, options: &UpstreamOptions) {
    let log = |message: &str| get_logger(Some(LOGGER)).debug(message);
    let mut url = url.to_owned();
    let mut attempts = 0;
    let mut redirects = 0;
    loop {
        match io.pump(&url).await {
            End::ClientGone => return log("gateway_session client gone"),
            End::Idle => return log("gateway_session idle"),
            End::Closed(Some(NORMAL_CLOSURE)) => return log("gateway_session closed"),
            End::Redirect(path) => {
                let Some(target) = apply_redirect(&url, &path) else {
                    return log("gateway_session redirect rejected");
                };
                redirects += 1;
                if redirects > options.max_redirects {
                    return log("gateway_session too many redirects");
                }
                url = target;
                attempts = 0;
            }
            End::Closed(code) => {
                attempts += 1;
                if attempts > options.max_reconnects {
                    return log("gateway_session upstream lost");
                }
                log(&format!(
                    "gateway_session reconnect attempt={attempts} code={code:?}"
                ));
                if !io.reconnecting(options.reconnect_delay).await {
                    return log("gateway_session client gone");
                }
            }
        }
    }
}

/// One client and what its connections have in common.
pub(super) struct Session<R, W> {
    input: Input<R>,
    output: Output<W>,
    upstream: UpstreamOptions,
    limits: GatewayLimits,
    /// Clean input waiting for the first WebSocket.
    early: Vec<u8>,
    /// Sent first on every WebSocket.
    identity: Option<String>,
    token: Option<ResumeToken>,
    token_file: Option<TokenFile>,
    activity: Activity,
}

impl<R: ClientReader, W: ClientWriter> Session<R, W> {
    pub(super) fn new(
        reader: R,
        writer: W,
        protocol: Protocol,
        upstream: &UpstreamOptions,
        limits: &GatewayLimits,
    ) -> Self {
        Self {
            output: Output {
                writer: AsyncMutex::new(writer),
                telnet: matches!(protocol, Protocol::Telnet(_)),
                color_mode: upstream.color_mode,
                timeout: limits.write_timeout,
            },
            input: Input {
                reader,
                protocol,
                held: None,
                gone: false,
            },
            upstream: upstream.clone(),
            limits: limits.clone(),
            early: Vec::new(),
            identity: None,
            token: None,
            token_file: None,
            activity: Activity::new(limits.idle_timeout),
        }
    }

    /// Input read and cleaned before the session started.
    pub(super) fn with_early_input(mut self, data: Vec<u8>) -> Self {
        self.early = data;
        self
    }

    pub(super) fn with_identity(mut self, frame: Option<String>) -> Self {
        self.identity = frame;
        self
    }

    /// Runs the session against `url`, resuming from `token_file` if it can.
    pub(super) async fn run(mut self, url: &str, token_file: Option<TokenFile>) {
        if let Some(file) = &token_file {
            self.token = file.load().await;
        }
        self.token_file = token_file;
        let options = self.upstream.clone();
        run_session(&mut self, url, &options).await;
    }

    /// The control frames a WebSocket opens with.
    fn opening_frames(&self) -> Vec<String> {
        let resume = self.token.as_ref().and_then(|t| t.resume_frame().ok());
        let hello = self.upstream.advertise_redirect.then(hello_frame);
        self.identity
            .clone()
            .into_iter()
            .chain(resume)
            .chain(hello)
            .collect()
    }
}

impl<R: ClientReader, W: ClientWriter> SessionIo for Session<R, W> {
    async fn pump(&mut self, url: &str) -> End {
        let ws = tokio::select! {
            ws = dial(url, &self.upstream, &self.limits) => ws,
            () = self.input.wait_gone() => return End::ClientGone,
        };
        let ws = match ws {
            Ok(ws) => ws,
            Err(error) => {
                get_logger(Some(LOGGER)).debug(&format!("gateway_upstream unavailable: {error}"));
                return End::Closed(None);
            }
        };
        let mut opening = self.opening_frames();
        if !self.early.is_empty() {
            opening.push(terminal_frame(&std::mem::take(&mut self.early)));
        }
        let (mut sink, mut stream) = ws.split();
        let write_timeout = self.limits.write_timeout;
        let end = tokio::select! {
            end = async {
                for frame in opening {
                    if !send_text(&mut sink, frame, write_timeout).await {
                        return give_up_writing().await;
                    }
                }
                client_to_ws(&mut self.input, &self.output, &mut sink, &self.activity, write_timeout).await
            } => end,
            end = async {
                let mut downstream = Downstream {
                    output: &self.output,
                    activity: &self.activity,
                    token: &mut self.token,
                    token_file: self.token_file.as_ref(),
                    decoder: UpstreamDecoder::new(self.upstream.text_encoding),
                };
                downstream.run(&mut stream).await
            } => end,
            () = self.activity.expired() => End::Idle,
        };
        // A farewell; the upstream does not depend on it.
        let _ = tokio::time::timeout(CLOSE_GRACE, sink.close()).await;
        end
    }

    async fn reconnecting(&mut self, delay: Duration) -> bool {
        if self.output.write(RECONNECTING.to_vec()).await.is_err() {
            return false;
        }
        tokio::select! {
            () = tokio::time::sleep(delay) => true,
            () = self.input.wait_gone() => false,
        }
    }
}

/// Terminal input as the upstream expects it.
fn terminal_frame(data: &[u8]) -> String {
    encode_terminal_data(&ws_bytes_to_channel_str(data))
}

async fn send_text<S>(sink: &mut S, text: String, timeout: Duration) -> bool
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    let send = sink.send(Message::text(text));
    matches!(tokio::time::timeout(timeout, send).await, Ok(Ok(())))
}

/// After a failed write the reading side usually still has the last output and
/// the close code; give it the chance to finish first.
async fn give_up_writing() -> End {
    tokio::time::sleep(CLOSE_GRACE).await;
    End::Closed(None)
}

async fn client_to_ws<R, W, S>(
    input: &mut Input<R>,
    output: &Output<W>,
    sink: &mut S,
    activity: &Activity,
    write_timeout: Duration,
) -> End
where
    R: ClientReader,
    W: ClientWriter,
    S: Sink<Message, Error = WsError> + Unpin,
{
    while let Some(mut data) = input.next().await {
        activity.touch();
        if let Protocol::Telnet(negotiator) = &mut input.protocol {
            let fed = negotiator.feed(&data);
            if let Err(end) = output.write(fed.reply).await {
                return end;
            }
            data = fed.cleaned;
        }
        if data.is_empty() {
            continue;
        }
        if !send_text(sink, terminal_frame(&data), write_timeout).await {
            return give_up_writing().await;
        }
    }
    End::ClientGone
}

/// The direction from one WebSocket to the client.
struct Downstream<'a, W> {
    output: &'a Output<W>,
    activity: &'a Activity,
    token: &'a mut Option<ResumeToken>,
    token_file: Option<&'a TokenFile>,
    decoder: UpstreamDecoder,
}

impl<W: ClientWriter> Downstream<'_, W> {
    async fn run<S>(&mut self, stream: &mut S) -> End
    where
        S: Stream<Item = Result<Message, WsError>> + Unpin,
    {
        while let Some(Ok(message)) = stream.next().await {
            let done = match message {
                Message::Text(text) => self.text(text.as_str()).await,
                Message::Binary(raw) => self.binary(&raw).await,
                Message::Close(frame) => {
                    // Reading on answers the close.
                    let _ = tokio::time::timeout(CLOSE_GRACE, stream.next()).await;
                    Err(End::Closed(frame.map(|f| f.code.into())))
                }
                _ => Ok(()),
            };
            if let Err(end) = done {
                return end;
            }
        }
        End::Closed(None)
    }

    async fn binary(&mut self, raw: &Bytes) -> Result<(), End> {
        self.activity.touch();
        self.output.write_terminal(raw).await
    }

    async fn text(&mut self, message: &str) -> Result<(), End> {
        self.activity.touch();
        let events = match self.decoder.feed(message) {
            Ok(events) => events,
            Err(error) => {
                get_logger(Some(LOGGER)).debug(&format!("gateway_upstream skipped: {error}"));
                return Ok(());
            }
        };
        for event in events {
            match event {
                UpstreamEvent::Data(raw) => self.output.write_terminal(&raw).await?,
                UpstreamEvent::Token(token) => {
                    if let Some(file) = self.token_file {
                        file.save(&token).await;
                    }
                    *self.token = Some(token);
                }
                UpstreamEvent::ResumeOk => self.output.write(RESUMED.to_vec()).await?,
                UpstreamEvent::ResumeFailed => {
                    *self.token = None;
                    if let Some(file) = self.token_file {
                        file.delete().await;
                    }
                }
                UpstreamEvent::Redirect(path) => return Err(End::Redirect(path)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "pump_tests.rs"]
mod tests;
