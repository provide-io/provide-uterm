// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Own a program independently of local attachments and hub connections.
//! The caller hosts the worker until cancellation or PTY EOF. Local clients
//! connect over a private Unix socket and need no network credentials.

use crate::bridge::{
    BoxError, BoxFuture, BridgeConfig, InputMode, Session, TermBridge, Watch, Worker,
};
use crate::emulator::{EmulatorOptions, Encoding, TerminalEmulator};
use crate::screen::Utf8Decoder;
use crate::tunnelclient::{PtySource, SpawnedPty};
use serde_json::{Map, Value};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{broadcast, mpsc},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

/// Settings for a single persistent terminal. The token is never logged.
pub struct WorkerOptions {
    /// Stable caller-selected name on the hub.
    pub id: String,
    /// Absolute path inside an owner-only directory.
    pub socket: PathBuf,
    /// Executable and arguments, without shell parsing.
    pub command: Vec<String>,
    /// Optional origin of the hub.
    pub server: Option<String>,
    /// Credential for the worker connection only.
    pub token: Option<String>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn check_path(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.as_os_str().len() > 100 || path.file_name().is_none() {
        return Err(invalid(
            "expected an absolute socket path of at most 100 bytes",
        ));
    }
    let dir = path
        .parent()
        .ok_or_else(|| invalid("missing parent"))?
        .symlink_metadata()?;
    if !dir.is_dir() || dir.mode() & 0o077 != 0 || dir.uid() != rustix::process::geteuid().as_raw()
    {
        return Err(invalid(
            "worker socket requires a private directory owned by this user",
        ));
    }
    Ok(())
}

mod socket_file;
use socket_file::SocketFile;

/// Open a local terminal stream. Drop the stream to detach. Output begins
/// with an ANSI repaint and continues with raw PTY bytes. Input goes straight
/// to the child. Only one local attachment is served at a time.
///
/// # Errors
/// Refuses foreign, non-private, missing or non-socket paths.
pub async fn attach(path: &Path) -> io::Result<UnixStream> {
    check_path(path)?;
    let meta = path.symlink_metadata()?;
    if !meta.file_type().is_socket()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o600
    {
        return Err(invalid(
            "worker socket must be owned by this user and mode 0600",
        ));
    }
    UnixStream::connect(path).await
}

struct Display {
    terminal: TerminalEmulator,
    decoder: Utf8Decoder,
    watch: Option<Watch>,
}
struct Program {
    display: Mutex<Display>,
    input: mpsc::Sender<Vec<u8>>,
    updates: broadcast::Sender<Arc<[u8]>>,
    pty: Arc<SpawnedPty>,
}
impl Program {
    fn lock(&self) -> MutexGuard<'_, Display> {
        self.display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn output(&self, chunk: &[u8]) {
        let (watch, text) = {
            let mut d = self.lock();
            d.terminal.process(chunk);
            let _ = self.updates.send(Arc::from(chunk));
            (d.watch.clone(), d.decoder.decode(chunk))
        };
        if let Some(watch) = watch.filter(|_| !text.is_empty()) {
            watch(&Map::from_iter([("text".into(), text.into())]), &[]);
        }
    }

    async fn local(&self, mut stream: UnixStream) -> io::Result<()> {
        // Subscribe and snapshot under the same lock so there is no gap or replay.
        let (mut rx, initial) = {
            let d = self.lock();
            (
                self.updates.subscribe(),
                format!(
                    "\x1b[2J\x1b[H{}",
                    d.terminal.ansi_screen().replace('\n', "\r\n")
                ),
            )
        };
        let (mut reader, mut writer) = stream.split();
        let input = async {
            let mut buf = [0; 4096];
            loop {
                let n = reader.read(&mut buf).await?;
                if n == 0 || self.input.send(buf[..n].to_vec()).await.is_err() {
                    return Ok(());
                }
            }
        };
        let output = async {
            writer.write_all(initial.as_bytes()).await?;
            while let Ok(bytes) = rx.recv().await {
                if bytes.is_empty() {
                    break;
                }
                writer.write_all(&bytes).await?;
            }
            Ok(())
        };
        tokio::select! { result=input=>result,result=output=>result }
    }
}

// Keep stream order under load. The bridge cancels its receive loop on
// disconnect, dropping any pending send rather than replaying it later.
async fn queue_input(input: &mpsc::Sender<Vec<u8>>, data: &str) -> Result<(), BoxError> {
    if data.len() > 65536 {
        return Err(invalid("input exceeds 65536 bytes").into());
    }
    input
        .send(data.as_bytes().to_vec())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "PTY input unavailable"))?;
    Ok(())
}

impl Session for Program {
    fn add_watch(&self, watch: Watch) {
        self.lock().watch = Some(watch);
    }
    fn send<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(queue_input(&self.input, data))
    }
    fn set_size(&self, cols: u16, rows: u16) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(async move {
            if cols == 0 || rows == 0 || cols > 512 || rows > 256 {
                return Err(invalid("invalid terminal size").into());
            }
            let mut d = self.lock();
            self.pty.resize(cols, rows)?;
            d.terminal.resize(cols.into(), rows.into())?;
            Ok(())
        })
    }
    fn snapshot(&self) -> Option<Map<String, Value>> {
        let mut snap = self.lock().terminal.get_snapshot();
        snap.raw_tail.clear();
        match serde_json::to_value(snap).ok()? {
            Value::Object(fields) => Some(fields),
            _ => None,
        }
    }
}
struct Owner(Arc<Program>);
impl Worker for Owner {
    fn session(&self) -> Option<Arc<dyn Session>> {
        Some(self.0.clone())
    }
    // Interactive PTYs have no automation loop to pause or step.
    fn set_hijacked(&self, _: bool) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(async { Ok(()) })
    }
    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(async { Ok(()) })
    }
}

impl WorkerOptions {
    /// Validate before opening any terminal or socket.
    ///
    /// # Errors
    /// Invalid identifiers, arguments, credentials or directory permissions.
    pub fn validate(&self) -> io::Result<()> {
        if self.id.len() > 64
            || !self
                .id
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(invalid("invalid worker id"));
        }
        if self.command.first().is_none_or(String::is_empty)
            || crate::pty::validate_args(&self.command).is_err()
        {
            return Err(invalid("expected executable and valid arguments"));
        }
        if self.token.is_some() && self.server.is_none() {
            return Err(invalid("token requires server"));
        }
        if self.token.as_ref().is_some_and(|t| {
            t.is_empty() || t.len() > 8192 || !t.bytes().all(|b| b.is_ascii_graphic())
        }) {
            return Err(invalid("invalid worker token"));
        }
        if let Some(raw) = &self.server {
            let url = url::Url::parse(raw).map_err(|_| invalid("invalid server URL"))?;
            if !matches!(url.scheme(), "http" | "https" | "ws" | "wss")
                || raw.contains(['?', '#', '@', '\\'])
                || raw.chars().any(char::is_whitespace)
                || raw
                    .split_once("://")
                    .is_none_or(|(_, rest)| rest.starts_with('/'))
                || url.host().is_none()
                || url.port() == Some(0)
            {
                return Err(invalid("invalid server URL"));
            }
        }
        check_path(&self.socket)
    }

    /// Run until the child exits or the caller cancels. Hub reconnections
    /// and local disconnects leave the PTY and its emulator alive.
    ///
    /// # Errors
    /// Invalid settings, startup failure, or local listener failure.
    pub async fn run(self, stop: CancellationToken) -> Result<(), BoxError> {
        self.validate()?;
        SocketFile::recover(&self.socket).await?;
        let listener = UnixListener::bind(&self.socket)?;
        let _file = SocketFile::track(&self.socket)?;
        let terminal = TerminalEmulator::new(EmulatorOptions {
            cols: 80,
            rows: 24,
            encoding: Encoding::Utf8,
            ..Default::default()
        })?;
        let (input, mut incoming) = mpsc::channel::<Vec<u8>>(16);
        let pty = Arc::new(SpawnedPty::spawn(&self.command)?);
        let mut reader = pty.reader()?;
        let mut writer = pty.writer()?;
        let program = Arc::new(Program {
            display: Mutex::new(Display {
                terminal,
                decoder: Utf8Decoder::default(),
                watch: None,
            }),
            input,
            updates: broadcast::channel(64).0,
            pty: pty.clone(),
        });
        let bridge = if let Some(url) = self.server {
            let mut config = BridgeConfig::new(Arc::new(Owner(program.clone())), self.id, url);
            config.bearer_token = self.token;
            config.input_mode = InputMode::Hijack;
            let bridge = TermBridge::new(config)?;
            bridge.attach_session();
            bridge.start().await?;
            Some(bridge)
        } else {
            None
        };
        let (tx, mut rx) = mpsc::channel(16);
        std::thread::Builder::new()
            .name("uterm-output".into())
            .spawn(move || {
                let mut buf = [0; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.blocking_send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("uterm-input".into())
            .spawn(move || {
                while let Some(bytes) = incoming.blocking_recv() {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                }
            })?;
        let mut clients = JoinSet::new();
        let result = loop {
            tokio::select! {
                () = stop.cancelled() => break Ok(()),
                chunk = rx.recv() => {
                    let Some(bytes) = chunk else {
                        // Empty chunks never come from the PTY. Queue an end
                        // marker behind its last output and bound the drain.
                        if !clients.is_empty() {
                            let _ = program.updates.send(Arc::from([]));
                            let _ = tokio::time::timeout(Duration::from_secs(1), clients.join_next()).await;
                        }
                        break Ok(());
                    };
                    program.output(&bytes);
                },
                _ = clients.join_next(), if !clients.is_empty() => {},
                socket = listener.accept() => match socket {
                    Ok((socket, _)) => {
                        let _ = clients.try_join_next();
                        if clients.is_empty() {
                            let local = program.clone();
                            clients.spawn(async move {
                                let _ = local.local(socket).await;
                            });
                        }
                    }
                    Err(error) => break Err(error),
                }
            }
        };
        clients.shutdown().await;
        if let Some(bridge) = bridge {
            bridge.finish(Duration::from_secs(1)).await;
        }
        pty.close()?;
        result.map_err(Into::into)
    }
}

#[cfg(test)]
mod input_tests {
    use super::{mpsc, queue_input, BoxError};

    #[tokio::test]
    async fn remote_input_waits_for_capacity_in_order() -> Result<(), BoxError> {
        let (input, mut receiver) = mpsc::channel(1);
        queue_input(&input, "first").await?;
        let next = queue_input(&input, "second");
        tokio::pin!(next);
        assert!(futures_util::poll!(&mut next).is_pending());
        assert_eq!(receiver.recv().await.as_deref(), Some(b"first".as_slice()));
        next.await?;
        assert_eq!(receiver.recv().await.as_deref(), Some(b"second".as_slice()));
        assert!(queue_input(&input, &"x".repeat(65537)).await.is_err());
        drop(receiver);
        assert!(queue_input(&input, "closed").await.is_err());
        Ok(())
    }
}
