// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Full RFC 854 telnet client (port of `transports/telnet.go`).

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use provide_telemetry::get_logger;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex as AsyncMutex;

use super::close::{close_from_io_error, CloseInitiator, TransportClose, TransportClosedError};
use super::error::TransportError;
use super::net::{dial, join_host_port, lock, within, CloseSignal, Deadline, SendFailure};
use super::options::{validate_max_bytes, validate_size, validate_target, ConnectOptions};
use super::telnet_negotiate::TelnetNegotiator;
use super::telnet_parse::{awaits_subnegotiation_end, escape_outgoing, parse_telnet_buffer};
use super::{ConnectionTransport, TransportFuture};

/// Bound on received bytes not yet parsed. A peer sending `IAC SB` without
/// `IAC SE` would otherwise grow the buffer without end; no legitimate
/// subnegotiation comes near this.
pub const MAX_RX_BUF_BYTES: usize = 256 * 1024;
/// Bound on bytes queued for a peer that does not read. A peer that keeps
/// asking for the window size or terminal type while ignoring the answers
/// would otherwise grow the queue without end.
pub const MAX_TX_BACKLOG_BYTES: usize = 1024 * 1024;

/// Most bytes taken off the socket in one `receive`.
const READ_CHUNK_BYTES: usize = 64 * 1024;
/// Bound on the farewell of a `disconnect`.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
const LOGGER: &str = "uterm.transports.telnet";

type BoxReader = Box<dyn AsyncRead + Send + Unpin>;
type BoxWriter = Box<dyn AsyncWrite + Send + Unpin>;

/// Telnet client implementing [`ConnectionTransport`].
///
/// Option negotiation is answered inside `receive`, in stream order and
/// before it returns, rather than by background tasks as in Python.
#[derive(Default)]
pub struct TelnetTransport {
    connection: Mutex<Option<Arc<Connection>>>,
}

struct Connection {
    rx: AsyncMutex<Rx>,
    tx: AsyncMutex<Tx>,
    outbox: Mutex<Outbox>,
    /// Raised when the connection ends; aborts whatever is in flight.
    over: CloseSignal,
    failed: SendFailure,
    peer_ip: Option<IpAddr>,
    write_timeout: Duration,
}

struct Rx {
    reader: BoxReader,
    /// Received and not yet parsed: an incomplete telnet sequence.
    buf: Vec<u8>,
    /// Parsed but not yet returned, so a cancelled `receive` loses nothing.
    ready: Vec<u8>,
}

struct Tx {
    writer: BoxWriter,
    /// Bytes being written; those before `at` already are. Kept here so that
    /// a cancelled write resumes where it stopped instead of tearing a frame.
    buf: Vec<u8>,
    at: usize,
}

struct Outbox {
    negotiator: TelnetNegotiator,
    /// Bytes no writer has picked up yet.
    pending: Vec<u8>,
}

impl Connection {
    /// Writes out everything queued. Cancel-safe.
    async fn flush(&self) -> std::io::Result<()> {
        let mut tx = self.tx.lock().await;
        let tx = &mut *tx;
        loop {
            let unwritten = tx.buf.get(tx.at..).unwrap_or_default();
            if unwritten.is_empty() {
                tx.at = 0;
                tx.buf = std::mem::take(&mut lock(&self.outbox).pending);
                if tx.buf.is_empty() {
                    return tx.writer.flush().await;
                }
                continue;
            }
            match tx.writer.write(unwritten).await? {
                0 => return Err(std::io::ErrorKind::WriteZero.into()),
                written => tx.at = tx.at.saturating_add(written),
            }
        }
    }

    /// Queues bytes under the outbox lock; whether the backlog is within its
    /// bound.
    fn queue(&self, add: impl FnOnce(&mut Outbox)) -> bool {
        let mut outbox = lock(&self.outbox);
        if outbox.pending.len() > MAX_TX_BACKLOG_BYTES {
            return false;
        }
        add(&mut outbox);
        true
    }
}

/// What one read of the socket led to.
enum Read {
    Data,
    Eof,
    Failed(std::io::Error),
    Over(TransportClose),
}

fn backlog_exceeded() -> TransportClosedError {
    TransportClosedError::new(
        format!("telnet send backlog exceeded {MAX_TX_BACKLOG_BYTES} bytes"),
        TransportClose::new(CloseInitiator::Local).with_reason("send backlog exceeded"),
    )
}

impl TelnetTransport {
    /// An unconnected transport.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Speaks telnet over an already open stream, replacing any existing
    /// connection. `peer_ip` is what [`TelnetTransport::peer_ip`] reports.
    ///
    /// # Errors
    /// An invalid option.
    pub async fn attach<S>(
        &self,
        stream: S,
        peer_ip: Option<IpAddr>,
        options: &ConnectOptions,
    ) -> Result<(), TransportError>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        options.validate()?;
        let (reader, writer) = tokio::io::split(stream);
        let mut negotiator = TelnetNegotiator::new(options.cols, options.rows, &options.term);
        let mut pending = Vec::new();
        negotiator.open(&mut pending);
        let connection = Arc::new(Connection {
            rx: AsyncMutex::new(Rx {
                reader: Box::new(reader),
                buf: Vec::new(),
                ready: Vec::new(),
            }),
            tx: AsyncMutex::new(Tx {
                writer: Box::new(writer),
                buf: Vec::new(),
                at: 0,
            }),
            outbox: Mutex::new(Outbox {
                negotiator,
                pending,
            }),
            over: CloseSignal::default(),
            failed: SendFailure::default(),
            peer_ip,
            write_timeout: options.write_timeout,
        });
        let previous = lock(&self.connection).replace(Arc::clone(&connection));
        if let Some(previous) = previous {
            previous
                .over
                .raise(TransportClose::new(CloseInitiator::Local));
        }
        // A peer that already hung up is reported by the next receive.
        let _ = Deadline::after(options.write_timeout)
            .limit(connection.flush())
            .await;
        Ok(())
    }

    /// The connected peer's IP address: the one actually dialed, for egress
    /// validation after name resolution.
    #[must_use]
    pub fn peer_ip(&self) -> Option<IpAddr> {
        lock(&self.connection).as_ref().and_then(|c| c.peer_ip)
    }

    /// Records a new terminal size and reports it to the peer (NAWS).
    ///
    /// # Errors
    /// A zero size, no connection, or a connection that has ended.
    pub async fn set_size(&self, cols: u16, rows: u16) -> Result<(), TransportError> {
        validate_size(cols, rows)?;
        let connection = self.writable()?;
        self.transmit(&connection, |outbox| {
            outbox.negotiator.resize(cols, rows, &mut outbox.pending);
        })
        .await
    }

    fn current(&self) -> Result<Arc<Connection>, TransportError> {
        lock(&self.connection)
            .clone()
            .ok_or(TransportError::NotConnected)
    }

    /// The connection, unless a send has already failed on it.
    fn writable(&self) -> Result<Arc<Connection>, TransportError> {
        let connection = self.current()?;
        if connection.failed.is_noted() {
            return Err(TransportError::NotConnected);
        }
        Ok(connection)
    }

    /// Ends `connection`, leaving alone any newer one that replaced it.
    fn drop_connection(&self, connection: &Arc<Connection>, close: TransportClose) {
        connection.over.raise(close);
        let mut slot = lock(&self.connection);
        if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, connection)) {
            *slot = None;
        }
    }

    fn fail(
        &self,
        connection: &Arc<Connection>,
        message: impl Into<String>,
        close: TransportClose,
    ) -> TransportClosedError {
        self.drop_connection(connection, close.clone());
        TransportClosedError::new(message, close)
    }

    /// Queues bytes and waits for them to be written. After a failure what the
    /// peer said last can still be received.
    async fn transmit(
        &self,
        connection: &Arc<Connection>,
        add: impl FnOnce(&mut Outbox) + Send,
    ) -> Result<(), TransportError> {
        let failed = |close: TransportClose| {
            connection.failed.note(close.clone());
            TransportClosedError::new("Send failed", close)
        };
        if !connection.queue(add) {
            let error = backlog_exceeded();
            connection.failed.note(error.close.clone());
            return Err(error.into());
        }
        let written = tokio::select! {
            biased;
            close = connection.over.wait() => {
                return Err(TransportClosedError::new("Send failed", close).into());
            }
            written = Deadline::after(connection.write_timeout).limit(connection.flush()) => written,
        };
        match written {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => {
                let close = close_from_io_error(&error);
                Err(failed(close).with_source(error).into())
            }
            None => {
                let close = TransportClose::new(CloseInitiator::Local).with_reason("write timeout");
                Err(failed(close).into())
            }
        }
    }

    async fn receive_bytes(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, TransportError> {
        validate_max_bytes(max_bytes)?;
        let connection = self.current()?;
        let deadline = Deadline::after(timeout);
        let Some(mut rx) = deadline.limit(connection.rx.lock()).await else {
            return Ok(Vec::new());
        };
        if !rx.ready.is_empty() {
            return Ok(std::mem::take(&mut rx.ready));
        }

        let scanned = rx.buf.len();
        let mut chunk = vec![0; max_bytes.min(READ_CHUNK_BYTES)];
        let read = async {
            tokio::select! {
                biased;
                close = connection.over.wait() => Read::Over(close),
                close = connection.failed.given_up() => Read::Over(close),
                read = rx.reader.read(&mut chunk) => match read {
                    Ok(0) => Read::Eof,
                    Ok(n) => {
                        rx.buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
                        Read::Data
                    }
                    Err(error) => Read::Failed(error),
                },
            }
        };
        match deadline.limit(read).await {
            None => return Ok(Vec::new()),
            Some(Read::Data) => {}
            Some(Read::Over(close)) => {
                return Err(self.fail(&connection, "Connection closed", close).into());
            }
            Some(Read::Eof) => return self.ended(&connection, &mut rx, None),
            Some(Read::Failed(error)) => return self.ended(&connection, &mut rx, Some(error)),
        }

        let mut replies = false;
        if !awaits_subnegotiation_end(&rx.buf, scanned) {
            let parsed = parse_telnet_buffer(&rx.buf, false);
            rx.buf.drain(..parsed.consumed);
            rx.ready = parsed.payload;
            // Nobody takes an answer after a failed send.
            replies = !parsed.events.is_empty() && !connection.failed.is_noted();
            let queued = !replies
                || connection.queue(|outbox| {
                    for event in &parsed.events {
                        outbox.negotiator.answer(event, &mut outbox.pending);
                    }
                });
            if !queued {
                let TransportClosedError { message, close, .. } = backlog_exceeded();
                return Err(self.fail(&connection, message, close).into());
            }
        }
        if rx.buf.len() > MAX_RX_BUF_BYTES {
            let message = format!(
                "telnet receive buffer exceeded {MAX_RX_BUF_BYTES} bytes \
                 (likely IAC SB without IAC SE) — closing connection"
            );
            let close =
                TransportClose::new(CloseInitiator::Local).with_reason("receive buffer exceeded");
            return Err(self.fail(&connection, message, close).into());
        }
        if replies {
            // What the peer does not take in time stays queued for the next
            // call; a write failure is reported by the next send or receive.
            let _ = deadline.limit(connection.flush()).await;
        }
        Ok(std::mem::take(&mut rx.ready))
    }

    /// The stream is over: hand out the incomplete sequence left in the
    /// buffer as data, or report the close.
    fn ended(
        &self,
        connection: &Arc<Connection>,
        rx: &mut Rx,
        error: Option<std::io::Error>,
    ) -> Result<Vec<u8>, TransportError> {
        let rest = parse_telnet_buffer(&std::mem::take(&mut rx.buf), true).payload;
        let failure = match error {
            None => self.fail(
                connection,
                "Connection closed by remote",
                TransportClose::new(CloseInitiator::Remote),
            ),
            Some(error) => self
                .fail(connection, "Connection lost", close_from_io_error(&error))
                .with_source(error),
        };
        if rest.is_empty() {
            Err(failure.into())
        } else {
            Ok(rest)
        }
    }
}

impl ConnectionTransport for TelnetTransport {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            validate_target(host, port)?;
            options.validate()?;
            self.disconnect().await?;
            let target = join_host_port(host, port);
            let stream = within(options.timeout, &target, dial(host, port, &target)).await?;
            let peer_ip = stream.peer_addr().ok().map(|addr| addr.ip());
            self.attach(stream, peer_ip, options).await?;
            get_logger(Some(LOGGER)).debug(&format!("telnet_transport connected to {target}"));
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            let Some(connection) = lock(&self.connection).take() else {
                return Ok(());
            };
            connection
                .over
                .raise(TransportClose::new(CloseInitiator::Local));
            let farewell = async {
                let mut tx = connection.tx.lock().await;
                // The peer may be gone already; the connection ends either way.
                let _ = tx.writer.shutdown().await;
            };
            let _ = Deadline::after(SHUTDOWN_TIMEOUT).limit(farewell).await;
            get_logger(Some(LOGGER)).debug("telnet_transport disconnected");
            Ok(())
        })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            let connection = self.writable()?;
            self.transmit(&connection, |outbox| {
                outbox.pending.extend_from_slice(&escape_outgoing(data));
            })
            .await
        })
    }

    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(self.receive_bytes(max_bytes, timeout))
    }

    fn is_connected(&self) -> bool {
        self.writable().is_ok()
    }
}
