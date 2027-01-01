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
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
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

struct SocketFile {
    path: PathBuf,
    dev: u64,
    ino: u64,
}
impl Drop for SocketFile {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.dev() == self.dev && m.ino() == self.ino)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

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

impl Session for Program {
    fn add_watch(&self, watch: Watch) {
        self.lock().watch = Some(watch);
    }
    fn send<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move {
            if data.len() > 65536 {
                return Err(invalid("input exceeds 65536 bytes").into());
            }
            self.input
                .try_send(data.as_bytes().to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "PTY input unavailable"))?;
            Ok(())
        })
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
        let listener = UnixListener::bind(&self.socket)?;
        let m = self.socket.symlink_metadata()?;
        let _file = SocketFile {
            path: self.socket.clone(),
            dev: m.dev(),
            ino: m.ino(),
        };
        std::fs::set_permissions(&self.socket, std::fs::Permissions::from_mode(0o600))?;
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
