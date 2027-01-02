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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::oneshot;
/// Map decoded output to text visible to the hub.
pub type RemoteFilter = Arc<dyn Fn(&str) -> String + Send + Sync>;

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
    /// Initial width.
    pub cols: u16,
    /// Initial height.
    pub rows: u16,
    /// Optional RGB foreground for OSC 10 queries.
    pub foreground: Option<[u8; 3]>,
    /// Optional RGB background for OSC 11 queries.
    pub background: Option<[u8; 3]>,
    /// Absolute child directory.
    pub cwd: Option<PathBuf>,
    /// Child environment overrides.
    pub env: std::collections::BTreeMap<String, String>,
    /// Transform output before streaming and building remote snapshots.
    pub remote_filter: Option<RemoteFilter>,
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
/// with an ANSI repaint. Decode reads and handle key requests with [`Attachment`].
/// Double literal 0x1d bytes in ordinary input. Only one viewer can attach.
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

mod prompts;
pub use prompts::Attachment;
struct Display {
    prompt: Option<prompts::Pending>,
    serial: u32,
    terminal: TerminalEmulator,
    remote: Option<TerminalEmulator>,
    decoder: Utf8Decoder,
    watch: Option<Watch>,
}
struct Program {
    events: broadcast::Sender<bool>,
    attached: AtomicBool,
    filter: Option<RemoteFilter>,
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
    async fn output(&self, chunk: &[u8]) {
        let (watch, text, replies) = {
            let mut d = self.lock();
            let raw = d.decoder.decode(chunk);
            let (shown, replies) = d.terminal.worker_output(&raw);
            if d.prompt.is_none() && !shown.is_empty() {
                let _ = self.updates.send(prompts::escape(shown.as_bytes()).into());
            }
            (
                d.watch.clone(),
                if self.filter.is_some() { raw } else { shown },
                replies,
            )
        };
        if !replies.is_empty() {
            let _ = self.input.send(replies.into_bytes()).await;
        }
        let text = if let Some(filter) = &self.filter {
            let filtered = if text.is_empty() {
                String::new()
            } else {
                filter(&text)
            };
            self.lock()
                .remote
                .as_mut()
                .map_or_else(String::new, |remote| remote.worker_output(&filtered).0)
        } else {
            text
        };
        if let Some(watch) = watch.filter(|_| !text.is_empty()) {
            watch(&Map::from_iter([("text".into(), text.into())]), &[]);
        }
    }

    async fn local_keys(&self, keys: &[u8]) -> io::Result<()> {
        if self.lock().prompt.is_none() {
            self.input
                .send(keys.to_vec())
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        }
        Ok(())
    }

    async fn local(&self, mut stream: UnixStream) -> io::Result<()> {
        // Subscribe and snapshot under the same lock so there is no gap or replay.
        let (mut rx, initial) = {
            let d = self.lock();
            let rx = self.updates.subscribe();
            self.attached.store(true, Ordering::Release);
            let _ = self.events.send(true);
            (rx, d.repaint())
        };
        let (mut reader, mut writer) = stream.split();
        let input = async {
            let mut buf = [0; 4096];
            loop {
                let n = reader.read(&mut buf).await?;
                if n == 0 {
                    return Ok(());
                }
                let mut rest = &buf[..n];
                while !rest.is_empty() {
                    let end = rest.iter().position(|&c| c == 0x1d).unwrap_or(rest.len());
                    if end > 0 {
                        self.local_keys(&rest[..end]).await?;
                    }
                    if end == rest.len() {
                        break;
                    }
                    rest = &rest[end + 1..];
                    let mut control = AsyncReadExt::chain(&mut rest, &mut reader);
                    match control.read_u8().await? {
                        0x1d => self.local_keys(&[0x1d]).await?,
                        b'K' => {
                            let id = control.read_u32().await?;
                            let len = usize::from(control.read_u8().await?);
                            if len > 4 {
                                return Err(invalid("invalid key"));
                            }
                            let mut key = [0; 4];
                            control.read_exact(&mut key[..len]).await?;
                            self.answer(id, &key[..len]);
                        }
                        b'R' => {
                            self.set_size(control.read_u16().await?, control.read_u16().await?)
                                .await
                                .map_err(io::Error::other)?;
                        }
                        _ => return Err(invalid("invalid attachment control")),
                    }
                }
            }
        };
        let output = async {
            writer.write_all(&initial).await?;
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
            if let Some(remote) = &mut d.remote {
                remote.resize(cols.into(), rows.into())?;
            }
            Ok(())
        })
    }
    fn snapshot(&self) -> Option<Map<String, Value>> {
        let mut d = self.lock();
        let mut snap = match &mut d.remote {
            Some(remote) => remote.get_snapshot(),
            None => d.terminal.get_snapshot(),
        };
        snap.raw_tail.clear();
        match serde_json::to_value(snap).ok()? {
            Value::Object(mut fields) => {
                let terminal = d.remote.as_ref().unwrap_or(&d.terminal);
                fields.insert("ansi_repaint".into(), prompts::paint(terminal).into());
                Some(fields)
            }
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
    /// Local 80 by 24 terminal inheriting the calling process environment and directory.
    #[must_use]
    pub fn new(id: impl Into<String>, socket: impl Into<PathBuf>, command: Vec<String>) -> Self {
        Self {
            id: id.into(),
            socket: socket.into(),
            command,
            server: None,
            token: None,
            cols: 80,
            rows: 24,
            foreground: None,
            background: None,
            cwd: None,
            env: std::collections::BTreeMap::new(),
            remote_filter: None,
        }
    }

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
        resize_frame(self.cols, self.rows)?;
        if self
            .cwd
            .as_ref()
            .is_some_and(|p| !p.is_absolute() || !p.is_dir())
        {
            return Err(invalid("expected absolute working directory"));
        }
        for (key, value) in &self.env {
            if key.is_empty()
                || !key.bytes().enumerate().all(|(i, c)| {
                    c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
                || value.contains(char::from(0))
            {
                return Err(invalid("invalid child environment"));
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
        self.serve(stop, None).await
    }
    /// Start the program and wait for its listener.
    ///
    /// # Errors
    /// Invalid settings or startup failure.
    pub async fn start(self) -> Result<WorkerHandle, BoxError> {
        let stop = CancellationToken::new();
        let guard = stop.clone().drop_guard();
        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(self.serve(stop.clone(), Some(tx)));
        let Ok(program) = rx.await else {
            task.await??;
            return Err(invalid("worker ended at startup").into());
        };
        Ok(WorkerHandle {
            program,
            stop,
            task,
            _guard: guard,
        })
    }
    async fn serve(
        self,
        stop: CancellationToken,
        ready: Option<oneshot::Sender<Arc<Program>>>,
    ) -> Result<(), BoxError> {
        self.validate()?;
        SocketFile::recover(&self.socket).await?;
        let listener = UnixListener::bind(&self.socket)?;
        let _file = SocketFile::track(&self.socket)?;
        let size = EmulatorOptions {
            cols: self.cols.into(),
            rows: self.rows.into(),
            encoding: Encoding::Utf8,
            ..Default::default()
        };
        let remote = self
            .remote_filter
            .as_ref()
            .map(|_| TerminalEmulator::new(size.clone()))
            .transpose()?;
        let mut terminal = TerminalEmulator::new(size)?;
        terminal.worker_colors(self.foreground, self.background);
        let (input, mut incoming) = mpsc::channel::<Vec<u8>>(16);
        let pty = Arc::new(SpawnedPty::spawn_at(
            &self.command,
            self.cwd.as_deref(),
            &self.env,
            (self.cols, self.rows),
        )?);
        let mut reader = pty.reader()?;
        let mut writer = pty.writer()?;
        let program = Arc::new(Program {
            filter: self.remote_filter,
            events: broadcast::channel(64).0,
            attached: AtomicBool::new(false),
            display: Mutex::new(Display {
                prompt: None,
                serial: 0,
                remote,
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
        if let Some(sender) = ready {
            let _ = sender.send(program.clone());
        }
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
                    program.output(&bytes).await;
                },
                _ = clients.join_next(), if !clients.is_empty() => {},
                socket = listener.accept() => match socket {
                    Ok((socket, _)) => {
                        let _ = clients.try_join_next();
                        if clients.is_empty() {
                            let local = program.clone();
                            clients.spawn(async move {
                                let _ = local.local(socket).await;
                                local.detach();
                            });
                        }
                    }
                    Err(error) => break Err(error),
                }
            }
        };
        clients.shutdown().await;
        program.detach();
        if let Some(bridge) = bridge {
            bridge.finish(Duration::from_secs(1)).await;
        }
        pty.close()?;
        result.map_err(Into::into)
    }
}

/// Encode a local resize for an attached raw socket.
///
/// # Errors
/// Dimensions outside 1..=512 by 1..=256.
pub fn resize_frame(cols: u16, rows: u16) -> io::Result<[u8; 6]> {
    if !(1..=512).contains(&cols) || !(1..=256).contains(&rows) {
        return Err(invalid("invalid terminal size"));
    }
    let [a, b] = cols.to_be_bytes();
    let [c, d] = rows.to_be_bytes();
    Ok([0x1d, b'R', a, b, c, d])
}

/// In-process control independent of the interactive socket. Dropping it stops the worker.
pub struct WorkerHandle {
    program: Arc<Program>,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<Result<(), BoxError>>,
    _guard: tokio_util::sync::DropGuard,
}
impl WorkerHandle {
    /// Current local screen, before remote filtering.
    #[must_use]
    pub fn snapshot(&self) -> crate::session::Snapshot {
        self.program.lock().terminal.get_snapshot()
    }

    /// Screen available to the hub after filtering. Excludes the raw byte tail.
    #[must_use]
    pub fn remote_snapshot(&self) -> Option<Map<String, Value>> {
        self.program.snapshot()
    }
    /// Whether an interactive local client is connected.
    #[must_use]
    pub fn attached(&self) -> bool {
        self.program.attached.load(Ordering::Acquire)
    }
    /// Enqueue text for the PTY.
    ///
    /// # Errors
    /// Oversize input or unavailable PTY.
    pub async fn send(&self, data: &str) -> Result<(), BoxError> {
        if self.task.is_finished() || self.stop.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "worker stopped").into());
        }
        self.program.send(data).await
    }
    /// Resize the terminal and PTY together.
    ///
    /// # Errors
    /// Invalid dimensions or unavailable PTY.
    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), BoxError> {
        self.program.set_size(cols, rows).await
    }
    /// Request shutdown.
    pub fn shutdown(&self) {
        self.stop.cancel();
    }
    /// Wait for cleanup and return the child exit code when available.
    ///
    /// # Errors
    /// Listener or worker task failure.
    pub async fn wait(self) -> Result<Option<u32>, BoxError> {
        self.task.await??;
        Ok(self.program.pty.exit_code())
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
