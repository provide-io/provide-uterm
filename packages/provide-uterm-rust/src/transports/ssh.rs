// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! SSH client (port of `transports/ssh.go`): a PTY with an interactive shell.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use provide_telemetry::get_logger;
use russh::client::{self, DisconnectReason, Handle, Msg};
use russh::keys::{decode_secret_key, Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::keys::{PublicKey, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Preferred, Pty, Sig};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};

use super::close::{close_from_io_error, CloseInitiator, TransportClose, TransportClosedError};
use super::error::TransportError;
use super::known_hosts::KnownHosts;
use super::net::{dial, join_host_port, lock, raised, within, CloseSignal, Deadline, SendFailure};
use super::options::{
    validate_max_bytes, validate_size, validate_target, ConnectOptions, SshKeyAuth, SshOptions,
};
use super::{ConnectionTransport, TransportFuture};

/// How long to wait, once the output has ended, for the peer's exit status.
/// A peer that sends EOF but keeps the channel open would otherwise hold the
/// close report back forever.
const EXIT_WAIT: Duration = Duration::from_millis(500);
/// Bound on the farewell of a `disconnect`.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// Bound on output that arrives before the shell request is answered.
const MAX_EARLY_OUTPUT_BYTES: usize = 1024 * 1024;
/// Longest peer-supplied close text kept.
const MAX_REASON_CHARS: usize = 256;
/// Line speed reported in the PTY modes, as the Go port does.
const TTY_SPEED: u32 = 14_400;
const LOGGER: &str = "uterm.transports.ssh";

/// SSH client implementing [`ConnectionTransport`].
///
/// The server's host key is verified against
/// [`SshOptions::known_hosts_files`]. With none configured, `connect` fails
/// before dialing unless the caller sets
/// [`SshOptions::insecure_skip_host_key_verify`]. SHA-1 signatures
/// (`ssh-rsa`) and CBC ciphers are not offered.
#[derive(Default)]
pub struct SshTransport {
    connection: Mutex<Option<Arc<Connection>>>,
}

struct Connection {
    /// Keeps the session alive, and says goodbye.
    session: Handle<ClientHandler>,
    peer_ip: Option<IpAddr>,
    writer: ChannelWriteHalf<Msg>,
    rx: AsyncMutex<Rx>,
    over: Arc<CloseSignal>,
    failed: SendFailure,
    /// Tells the reader task to stop; so does dropping it.
    quit: watch::Sender<bool>,
    write_timeout: Duration,
}

struct Rx {
    chunks: mpsc::Receiver<Vec<u8>>,
    /// The part of a chunk that did not fit the last `receive`.
    rest: Vec<u8>,
}

/// Why a handshake stopped, kept apart from the library's own errors so that
/// a rejected key is reported as such.
#[derive(Debug)]
enum HandlerError {
    HostKey(String),
    Ssh(russh::Error),
}

impl From<russh::Error> for HandlerError {
    fn from(error: russh::Error) -> Self {
        Self::Ssh(error)
    }
}

struct ClientHandler {
    host: String,
    port: u16,
    /// `None` accepts any key: the caller opted out.
    known_hosts: Option<KnownHosts>,
    /// How the session ended, when the library could tell.
    lost: Arc<Mutex<Option<TransportClose>>>,
}

impl client::Handler for ClientHandler {
    type Error = HandlerError;

    fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> {
        let Some(known_hosts) = &self.known_hosts else {
            return std::future::ready(Ok(true));
        };
        let key: &PublicKey = match presented {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            // Never offered, so never legitimately presented.
            PublicKeyOrCertificate::Certificate(_) => {
                return std::future::ready(Err(HandlerError::HostKey(
                    "host certificates are not supported".to_owned(),
                )));
            }
        };
        std::future::ready(
            known_hosts
                .check(&self.host, self.port, key)
                .map(|()| true)
                .map_err(HandlerError::HostKey),
        )
    }

    fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        let (close, result) = match reason {
            DisconnectReason::ReceivedDisconnect(info) => (
                TransportClose::new(CloseInitiator::Remote).with_reason(clean(&info.message)),
                Ok(()),
            ),
            DisconnectReason::Error(error) => (close_from_handler_error(&error), Err(error)),
        };
        *lock(&self.lost) = Some(close);
        std::future::ready(result)
    }
}

/// Peer-supplied text, made safe to put in a one-line summary.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_REASON_CHARS)
        .collect()
}

/// The end of the TCP stream is the peer closing; any other failure cannot
/// say who did.
fn close_from_handler_error(error: &HandlerError) -> TransportClose {
    match error {
        HandlerError::Ssh(russh::Error::Disconnect | russh::Error::HUP) => {
            TransportClose::new(CloseInitiator::Remote)
        }
        HandlerError::Ssh(russh::Error::IO(error)) => {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                TransportClose::new(CloseInitiator::Remote)
            } else {
                close_from_io_error(error)
            }
        }
        HandlerError::Ssh(error) => {
            TransportClose::new(CloseInitiator::Unknown).with_detail(format!("ssh: {error}"))
        }
        HandlerError::HostKey(reason) => {
            TransportClose::new(CloseInitiator::Local).with_detail(reason.clone())
        }
    }
}

fn signal_name(signal: &Sig) -> String {
    match signal {
        Sig::Custom(name) => clean(name),
        named => format!("{named:?}"),
    }
}

/// Moves output from the channel to `receive`, then records how it ended:
/// the peer closing, with the shell's exit status or signal as the reason.
async fn read_loop(
    mut channel: ChannelReadHalf,
    chunks: mpsc::Sender<Vec<u8>>,
    mut quit: watch::Receiver<bool>,
    over: Arc<CloseSignal>,
    lost: Arc<Mutex<Option<TransportClose>>>,
) {
    let mut reason = String::new();
    let mut until: Option<Deadline> = None;
    let remote = |reason| TransportClose::new(CloseInitiator::Remote).with_reason(reason);
    let close = loop {
        let next = async {
            match until {
                Some(deadline) => deadline.limit(channel.wait()).await,
                None => Some(channel.wait().await),
            }
        };
        let message = tokio::select! {
            biased;
            () = raised(&mut quit) => break TransportClose::new(CloseInitiator::Local),
            message = next => message,
        };
        match message {
            Some(Some(ChannelMsg::Data { data })) => {
                let delivered = tokio::select! {
                    biased;
                    () = raised(&mut quit) => false,
                    sent = chunks.send(data.to_vec()) => sent.is_ok(),
                };
                if !delivered {
                    break TransportClose::new(CloseInitiator::Local);
                }
            }
            Some(Some(ChannelMsg::ExitStatus { exit_status })) => {
                reason = format!("exit status {exit_status}");
            }
            Some(Some(ChannelMsg::ExitSignal { signal_name: s, .. })) => {
                reason = format!("signal {}", signal_name(&s));
            }
            Some(Some(ChannelMsg::Eof)) => {
                until.get_or_insert_with(|| Deadline::after(EXIT_WAIT));
            }
            Some(Some(ChannelMsg::Close)) | None => break remote(reason),
            Some(None) => {
                let lost = lock(&lost).take();
                break match lost {
                    Some(close) if reason.is_empty() => close,
                    _ => remote(reason),
                };
            }
            Some(Some(_)) => {}
        }
    };
    over.raise(close);
}

/// Decodes the private key. Deriving the key of an encrypted one is slow on
/// purpose, so call it off the async runtime.
pub(crate) fn load_key(key: &SshKeyAuth) -> Result<PrivateKey, TransportError> {
    let bad = |reason: String| TransportError::invalid("ssh.keys", reason);
    let pem = std::str::from_utf8(&key.private_key_pem).map_err(|e| bad(e.to_string()))?;
    let passphrase = key.passphrase.as_deref().filter(|p| !p.is_empty());
    decode_secret_key(pem, passphrase).map_err(|e| bad(e.to_string()))
}

/// The files a connection needs, read before anything is dialed.
struct Credentials {
    known_hosts: Option<KnownHosts>,
    keys: Vec<PrivateKey>,
}

async fn load_credentials(options: &SshOptions) -> Result<Credentials, TransportError> {
    let options = options.clone();
    let load = move || {
        let known_hosts = if options.insecure_skip_host_key_verify {
            None
        } else {
            Some(KnownHosts::load(&options.known_hosts_files)?)
        };
        let keys = options.keys().map(load_key).collect::<Result<_, _>>()?;
        Ok(Credentials { known_hosts, keys })
    };
    tokio::task::spawn_blocking(load)
        .await
        .map_err(|error| TransportError::Other(format!("ssh setup: {error}")))?
}

/// The library's algorithms without SHA-1 host-key signatures.
fn preferred_algorithms() -> Preferred {
    let mut preferred = Preferred::DEFAULT;
    preferred
        .key
        .to_mut()
        .retain(|algorithm| !matches!(algorithm, Algorithm::Rsa { hash: None }));
    preferred
}

fn failed(target: &str, error: russh::Error) -> TransportError {
    TransportError::Connect {
        target: target.to_owned(),
        source: error.into(),
    }
}

async fn authenticate(
    session: &mut Handle<ClientHandler>,
    options: &SshOptions,
    keys: Vec<PrivateKey>,
) -> Result<bool, russh::Error> {
    for key in keys {
        // RSA keys sign with SHA-2 only, whatever the server would accept.
        let hash = if key.algorithm().is_rsa() {
            let best = session.best_supported_rsa_hash().await?.flatten();
            Some(best.unwrap_or(HashAlg::Sha256))
        } else {
            None
        };
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        let result = session
            .authenticate_publickey(options.user.as_str(), key)
            .await?;
        if result.success() {
            return Ok(true);
        }
    }
    if let Some(password) = options.password() {
        let result = session
            .authenticate_password(options.user.as_str(), password)
            .await?;
        return Ok(result.success());
    }
    Ok(false)
}

/// Waits for the answer to a channel request, keeping any output that
/// arrives first.
async fn confirm(channel: &mut Channel<Msg>, early: &mut Vec<u8>) -> Result<(), russh::Error> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Data { data }) => {
                if early.len().saturating_add(data.len()) > MAX_EARLY_OUTPUT_BYTES {
                    return Err(russh::Error::Pending);
                }
                early.extend_from_slice(&data);
            }
            Some(ChannelMsg::Failure) => return Err(russh::Error::RequestDenied),
            Some(ChannelMsg::Close) | None => return Err(russh::Error::Disconnect),
            Some(_) => {}
        }
    }
}

struct Shell {
    session: Handle<ClientHandler>,
    peer_ip: Option<IpAddr>,
    channel: Channel<Msg>,
    early: Vec<u8>,
    lost: Arc<Mutex<Option<TransportClose>>>,
}

async fn open(
    host: &str,
    port: u16,
    target: &str,
    options: &ConnectOptions,
) -> Result<Shell, TransportError> {
    let credentials = load_credentials(&options.ssh).await?;
    let lost = Arc::new(Mutex::new(None));
    let handler = ClientHandler {
        host: host.to_owned(),
        port,
        known_hosts: credentials.known_hosts,
        lost: Arc::clone(&lost),
    };
    let mut config = client::Config::default();
    config.preferred = preferred_algorithms();
    let stream = dial(host, port, target).await?;
    let peer_ip = stream.peer_addr().ok().map(|addr| addr.ip());
    let mut session = client::connect_stream(Arc::new(config), stream, handler)
        .await
        .map_err(|error| match error {
            HandlerError::HostKey(reason) => TransportError::HostKeyRejected(reason),
            HandlerError::Ssh(error) => failed(target, error),
        })?;
    let accepted = authenticate(&mut session, &options.ssh, credentials.keys)
        .await
        .map_err(|error| failed(target, error))?;
    if !accepted {
        return Err(TransportError::AuthenticationFailed {
            user: options.ssh.user.clone(),
        });
    }
    let mut early = Vec::new();
    let shell = async {
        let mut channel = session.channel_open_session().await?;
        let modes = [
            (Pty::ECHO, 1),
            (Pty::TTY_OP_ISPEED, TTY_SPEED),
            (Pty::TTY_OP_OSPEED, TTY_SPEED),
        ];
        let (cols, rows) = (u32::from(options.cols), u32::from(options.rows));
        channel
            .request_pty(true, &options.term, cols, rows, 0, 0, &modes)
            .await?;
        confirm(&mut channel, &mut early).await?;
        channel.request_shell(true).await?;
        confirm(&mut channel, &mut early).await?;
        Ok(channel)
    };
    let channel = shell.await.map_err(|error| failed(target, error))?;
    Ok(Shell {
        session,
        peer_ip,
        channel,
        early,
        lost,
    })
}

impl SshTransport {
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

    /// Resizes the remote PTY.
    ///
    /// # Errors
    /// A zero size, no connection, or a connection that has ended.
    pub async fn set_size(&self, cols: u16, rows: u16) -> Result<(), TransportError> {
        validate_size(cols, rows)?;
        let connection = self.writable()?;
        let resize = connection
            .writer
            .window_change(u32::from(cols), u32::from(rows), 0, 0);
        self.write(&connection, "Window change failed", resize)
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

    /// Reports `close`, dropping `connection` unless a newer one replaced it.
    fn closed(
        &self,
        connection: &Arc<Connection>,
        message: &str,
        close: TransportClose,
    ) -> TransportClosedError {
        let mut slot = lock(&self.connection);
        if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, connection)) {
            *slot = None;
        }
        connection.quit.send_replace(true);
        TransportClosedError::new(message, close)
    }

    /// Runs one write, bounded and abandoned if the connection ends. After a
    /// failure what the peer said last can still be received.
    async fn write(
        &self,
        connection: &Arc<Connection>,
        message: &str,
        write: impl std::future::Future<Output = Result<(), russh::Error>>,
    ) -> Result<(), TransportError> {
        let failed = |close: TransportClose| {
            connection.failed.note(close.clone());
            TransportClosedError::new(message, close)
        };
        let written = tokio::select! {
            biased;
            close = connection.over.wait() => return Err(failed(close).into()),
            written = Deadline::after(connection.write_timeout).limit(write) => written,
        };
        match written {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => {
                // The session is gone; the reader is about to say why.
                let close = Deadline::after(EXIT_WAIT)
                    .limit(connection.over.wait())
                    .await
                    .unwrap_or_else(|| {
                        TransportClose::new(CloseInitiator::Unknown)
                            .with_detail(format!("ssh: {error}"))
                    });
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
        let next = async {
            let mut rx = connection.rx.lock().await;
            if rx.rest.is_empty() {
                rx.rest = rx.chunks.recv().await?;
            }
            let mut data = std::mem::take(&mut rx.rest);
            rx.rest = data.split_off(max_bytes.min(data.len()));
            Some(data)
        };
        let next = async {
            tokio::select! {
                biased;
                close = connection.failed.given_up() => Err(close),
                next = next => match next {
                    Some(data) => Ok(data),
                    None => Err(connection.over.wait().await),
                },
            }
        };
        match Deadline::after(timeout).limit(next).await {
            None => Ok(Vec::new()),
            Some(Ok(data)) => Ok(data),
            Some(Err(close)) => Err(self.closed(&connection, "Connection closed", close).into()),
        }
    }
}

impl ConnectionTransport for SshTransport {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            validate_target(host, port)?;
            options.validate()?;
            options.ssh.validate()?;
            self.disconnect().await?;
            let target = join_host_port(host, port);
            let shell = within(
                options.timeout,
                &target,
                Box::pin(open(host, port, &target, options)),
            )
            .await?;

            let (reader, writer) = shell.channel.split();
            // One chunk read ahead; beyond that the SSH window holds the peer
            // back.
            let (deliver, chunks) = mpsc::channel(1);
            let quit = watch::Sender::new(false);
            let over = Arc::new(CloseSignal::default());
            tokio::spawn(read_loop(
                reader,
                deliver,
                quit.subscribe(),
                Arc::clone(&over),
                shell.lost,
            ));
            let connection = Arc::new(Connection {
                session: shell.session,
                peer_ip: shell.peer_ip,
                writer,
                rx: AsyncMutex::new(Rx {
                    chunks,
                    rest: shell.early,
                }),
                over,
                failed: SendFailure::default(),
                quit,
                write_timeout: options.write_timeout,
            });
            let previous = lock(&self.connection).replace(connection);
            if let Some(previous) = previous {
                previous.quit.send_replace(true);
            }
            get_logger(Some(LOGGER)).debug("ssh_transport_connected");
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            let Some(connection) = lock(&self.connection).take() else {
                return Ok(());
            };
            connection.quit.send_replace(true);
            let farewell = async {
                // A session that is already gone needs neither.
                let _ = connection.writer.close().await;
                let _ = connection
                    .session
                    .disconnect(russh::Disconnect::ByApplication, "", "")
                    .await;
            };
            let _ = Deadline::after(DISCONNECT_TIMEOUT).limit(farewell).await;
            get_logger(Some(LOGGER)).debug("ssh_transport disconnected");
            Ok(())
        })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            let connection = self.writable()?;
            let write = connection.writer.data_bytes(data.to_vec());
            self.write(&connection, "Send failed", write).await
        })
    }

    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(self.receive_bytes(max_bytes, timeout))
    }

    fn is_connected(&self) -> bool {
        self.writable().is_ok_and(|c| c.over.get().is_none())
    }
}

#[cfg(test)]
#[path = "tests/ssh.rs"]
mod tests;
