// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A shell in a local PTY. Reference `connector.py`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pty_process::OwnedWritePty;
use serde_json::{json, Map, Value};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::captureframe::SocketMode;
use super::config::{
    check_keys, id, size, take_args, take_env, take_required, take_run_as, take_string, truthy,
};
use super::frame::{py_bool, snapshot, worker_hello, TailBuffer};
use super::socketutil::stopped;
use super::spawn::{self, Spawn, Stop};
use super::{
    lock, validate_args, validate_command, validate_env, validate_username, warn, CaptureSocket,
    ConfigError, Frame, InputMode, PamBackend, PamSession, PtyError, ResolveOpts, ResolvedUser,
    StubPamBackend, TerminalSize, UidMap, DEFAULT_PAM_SERVICE,
};
use crate::pycompat::str_repr;
use crate::screen::Utf8Decoder;

const NAME: &str = "PTYConnector";
const KEYS: &[&str] = &[
    "command",
    "args",
    "username",
    "password",
    "run_as",
    "run_as_uid",
    "run_as_gid",
    "env",
    "inject",
    "cols",
    "rows",
    "input_mode",
];
/// Characters of output kept for the snapshot.
pub const BUFFER_CAP: usize = 32768;
const READ_SIZE: usize = 4096;
/// How long a child has to act on the hangup before it is killed: time to
/// save shell history or an editor's swap file.
const STOP_GRACE: Duration = Duration::from_secs(1);
/// How long a child that is not reading may hold up a write.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

struct State {
    /// Between `start` and `stop`.
    attached: bool,
    /// The child still has the terminal open.
    connected: bool,
    paused: bool,
    flow_paused: bool,
    dirty: bool,
    buffer: TailBuffer,
    decoder: Utf8Decoder,
    input_mode: InputMode,
}

/// What the reader task shares with the connector.
pub(super) struct Shared {
    state: Mutex<State>,
    size: TerminalSize,
    /// True while nothing may be read: the terminal's buffer then fills and
    /// the child blocks, which is the point of a pause.
    hold: watch::Sender<bool>,
    /// True once stopping, to interrupt a blocked write.
    closed: watch::Sender<bool>,
}

struct Running {
    reader: AbortOnDrop,
    supervisor: JoinHandle<()>,
    stop: oneshot::Sender<Stop>,
    terminal: Arc<tokio::sync::Mutex<OwnedWritePty>>,
    // In drop order: the socket is unlinked before its directory goes, and
    // the PAM session closes last.
    capture: Option<Capture>,
    pam: Option<PamSession>,
}

pub(super) struct Capture {
    socket: CaptureSocket,
    dir: TempDir,
}

impl Capture {
    fn path(&self) -> &str {
        self.socket.path()
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A local PTY session, `connector_type = "pty"`: optionally logs in through
/// PAM, resolves the OS user, runs the command in a terminal as that user, and
/// supervises it. Dropping it kills the child.
pub struct PtyConnector {
    session_id: String,
    display_name: String,
    command: String,
    args: Vec<String>,
    username: Option<String>,
    password: Option<Zeroizing<String>>,
    run_as: ResolveOpts,
    extra_env: BTreeMap<String, String>,
    inject: bool,
    shared: Arc<Shared>,
    running: tokio::sync::Mutex<Option<Running>>,
    uid_map: UidMap,
    pam_backend: Arc<dyn PamBackend>,
    // Fixed outside tests.
    pub(super) is_root: fn() -> bool,
    pub(super) temp_root: Option<PathBuf>,
    pub(super) stop_grace: Duration,
}

impl fmt::Debug for PtyConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PtyConnector")
            .field("session_id", &self.session_id)
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

/// The capture library to preload. None is shipped: it is a C library, and
/// without it the connector behaves as the reference does when it is not
/// built.
fn capture_library() -> Option<PathBuf> {
    None
}

impl PtyConnector {
    /// Reads and validates a `connector_config`. Nothing is kept of one that
    /// is refused.
    ///
    /// # Errors
    ///
    /// When a key is unknown or missing, or a value cannot be used.
    pub fn new(
        session_id: &str,
        display_name: &str,
        mut config: Map<String, Value>,
    ) -> Result<Self, PtyError> {
        // Taken first, so that it is wiped whatever else is wrong.
        let password = take_string(&mut config, "password").map(|text| text.map(Zeroizing::new));
        check_keys(NAME, &config, KEYS)?;
        let password = password?;
        let command = take_required(NAME, &mut config, "command")?;
        validate_command(&command)?;
        let args = take_args(&mut config)?;
        validate_args(&args)?;
        let username = take_string(&mut config, "username")?;
        if let Some(username) = &username {
            validate_username(username)?;
        }
        let extra_env = take_env(&mut config)?;
        validate_env(&extra_env)?;
        let input_mode = match config.get("input_mode") {
            None | Some(Value::Null) => InputMode::default(),
            Some(value) => value
                .as_str()
                .and_then(InputMode::from_name)
                .ok_or_else(|| ConfigError::InvalidMode {
                    what: "input_mode",
                    value: value.as_str().map_or_else(|| value.to_string(), Into::into),
                })?,
        };
        let run_as = ResolveOpts {
            run_as: take_run_as(&mut config)?,
            run_as_uid: id(&config, "run_as_uid", "uid")?,
            run_as_gid: id(&config, "run_as_gid", "gid")?,
        };
        Ok(Self {
            session_id: session_id.into(),
            display_name: display_name.into(),
            command,
            args,
            username,
            password,
            run_as,
            extra_env,
            inject: config.get("inject").is_some_and(truthy),
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    attached: false,
                    connected: false,
                    paused: false,
                    flow_paused: false,
                    dirty: false,
                    buffer: TailBuffer::new(BUFFER_CAP),
                    decoder: Utf8Decoder::default(),
                    input_mode,
                }),
                size: size(&config)?,
                hold: watch::Sender::new(false),
                closed: watch::Sender::new(false),
            }),
            running: tokio::sync::Mutex::default(),
            uid_map: UidMap::new(BTreeMap::new(), false),
            pam_backend: Arc::new(StubPamBackend),
            is_root: || rustix::process::geteuid().is_root(),
            temp_root: None,
            stop_grace: STOP_GRACE,
        })
    }

    /// Logs in through `backend` instead of the default, which refuses
    /// everyone.
    #[must_use]
    pub fn with_pam_backend(mut self, backend: Arc<dyn PamBackend>) -> Self {
        self.pam_backend = backend;
        self
    }

    /// Resolves users through `uid_map` instead of the default, which has no
    /// table and refuses root.
    #[must_use]
    pub fn with_uid_map(mut self, uid_map: UidMap) -> Self {
        self.uid_map = uid_map;
        self
    }

    /// The name shown to viewers.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// Logs in, resolves the user, sets up capture and runs the command. On
    /// failure nothing is left behind. It may be started again once stopped.
    ///
    /// # Errors
    ///
    /// When it is already started, PAM or the uid map refuses the user, the
    /// privileges cannot be dropped, or the command cannot be run.
    pub async fn start(&self) -> Result<(), PtyError> {
        let mut running = self.running.lock().await;
        if running.is_some() {
            return Err(PtyError::AlreadyStarted(NAME));
        }
        let pam = self.log_in().await?;
        let user = self.resolve_user().await?;
        let capture = self.open_capture().await?;
        let env = build_env(
            pam.as_ref().map(PamSession::env),
            user.as_ref(),
            &self.extra_env,
            capture.as_ref().map(Capture::path),
            capture_library().as_deref(),
            cfg!(target_os = "macos"),
        );
        let spawned = spawn::spawn(Spawn {
            command: self.command.clone(),
            args: self.args.clone(),
            env,
            user,
            size: self.shared.size,
        })
        .await?;

        self.shared.closed.send_replace(false);
        {
            let mut state = lock(&self.shared.state);
            state.attached = true;
            state.connected = true;
        }
        let (stop, stopping) = oneshot::channel();
        let reader = read_loop(Arc::clone(&self.shared), spawned.reader);
        *running = Some(Running {
            reader: AbortOnDrop(tokio::spawn(reader)),
            supervisor: tokio::spawn(spawn::supervise(spawned.child, stopping)),
            stop,
            terminal: Arc::new(tokio::sync::Mutex::new(spawned.writer)),
            capture,
            pam,
        });
        Ok(())
    }

    async fn log_in(&self) -> Result<Option<PamSession>, PtyError> {
        let (Some(username), Some(password)) = (&self.username, &self.password) else {
            return Ok(None);
        };
        if !(self.is_root)() {
            return Err(PtyError::RootRequired);
        }
        let mut session = PamSession::new(DEFAULT_PAM_SERVICE, Arc::clone(&self.pam_backend))?;
        let (username, password) = (username.clone(), password.clone());
        blocking("PAM login", move || {
            session.authenticate(&username, &password)?;
            session.acct_mgmt()?;
            session.open_session()?;
            Ok(Some(session))
        })
        .await
    }

    pub(super) async fn resolve_user(&self) -> Result<Option<ResolvedUser>, PtyError> {
        let run_as = self.run_as.clone();
        if self.username.is_none() && run_as.run_as.is_none() && run_as.run_as_uid.is_none() {
            // The reference and Go ignore a lone gid and run as the server.
            return if run_as.run_as_gid.is_none() {
                Ok(None)
            } else {
                Err(ConfigError::Missing {
                    connector: "run_as_gid",
                    key: "run_as",
                }
                .into())
            };
        }
        let map = self.uid_map.clone();
        let username = self.username.clone().unwrap_or_default();
        blocking("user lookup", move || {
            Ok(Some(map.resolve(&username, &run_as)?))
        })
        .await
    }

    async fn open_capture(&self) -> Result<Option<Capture>, PtyError> {
        if !self.inject {
            return Ok(None);
        }
        let root = self.temp_root.clone().unwrap_or_else(std::env::temp_dir);
        let dir = tempfile::Builder::new()
            .prefix("uterm-cap-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in(root)
            .map_err(PtyError::io("create capture directory"))?;
        let path = dir.path().join("cap.sock");
        let socket = CaptureSocket::new(&path.to_string_lossy(), SocketMode::OwnerOnly)?;
        socket.start().await?;
        Ok(Some(Capture { socket, dir }))
    }

    /// Hangs up the terminal, gives the child a moment, then kills it, and
    /// releases the capture socket and PAM session. Idempotent.
    pub async fn stop(&self) {
        let Some(running) = self.running.lock().await.take() else {
            return;
        };
        self.shared.closed.send_replace(true);
        let Running {
            mut reader,
            supervisor,
            stop,
            terminal,
            capture,
            pam,
        } = running;
        reader.0.abort();
        // The reader holds the terminal open until it is gone.
        let _ = (&mut reader.0).await;
        let grace = self.stop_grace;
        // Refused only by a supervisor whose child is already reaped.
        let _ = stop.send(Stop { terminal, grace });
        let _ = supervisor.await;
        {
            let mut state = lock(&self.shared.state);
            state.attached = false;
            state.connected = false;
        }
        if let Some(Capture { socket, dir }) = capture {
            if let Err(err) = socket.stop().await {
                warn(&format!("pty capture socket clean-up failed: {err}"));
            }
            drop(dir);
        }
        drop(pam);
    }

    /// Whether the child still has the terminal open.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        let state = lock(&self.shared.state);
        state.attached && state.connected
    }

    /// A `snapshot` if there is output since the last poll, unless paused.
    /// Output a child left behind when it exited is still delivered.
    pub fn poll_messages(&self) -> Vec<Frame> {
        let mut state = lock(&self.shared.state);
        if !state.attached || state.paused || state.flow_paused || !state.dirty {
            return Vec::new();
        }
        state.dirty = false;
        vec![self.shared.snapshot(&state)]
    }

    /// Types `data` into the terminal, unless paused, and returns a snapshot.
    /// Waits while the child is not reading, up to a limit after which the
    /// rest is dropped.
    pub async fn handle_input(&self, data: &str) -> Vec<Frame> {
        // Not held while writing: that would keep `stop` out.
        let terminal = self
            .running
            .lock()
            .await
            .as_ref()
            .map(|running| Arc::clone(&running.terminal));
        let writable = self.is_connected() && !lock(&self.shared.state).paused;
        if let Some(terminal) = terminal.filter(|_| writable) {
            let mut closed = self.shared.closed.subscribe();
            let writing = async {
                let mut terminal = terminal.lock().await;
                tokio::time::timeout(WRITE_TIMEOUT, terminal.write_all(data.as_bytes())).await
            };
            tokio::select! {
                () = stopped(&mut closed) => {}
                written = writing => match written {
                    Ok(Ok(())) => {}
                    // The terminal fails the moment the child exits.
                    Ok(Err(_)) => lock(&self.shared.state).connected = false,
                    Err(_) => warn("pty input dropped: the child is not reading"),
                },
            }
        }
        vec![self.snapshot()]
    }

    /// `pause`, `resume` and `step` are the lease holder's; they stop input as
    /// well as output and answer with a snapshot. `flow_pause` and
    /// `flow_resume` are backpressure: they stop only output, and say nothing,
    /// since a snapshot would add to the congestion.
    pub fn handle_control(&self, action: &str) -> Vec<Frame> {
        let mut state = lock(&self.shared.state);
        let frames = match action {
            "flow_pause" => {
                state.flow_paused = true;
                Vec::new()
            }
            "flow_resume" => {
                state.flow_paused = false;
                Vec::new()
            }
            _ => {
                match action {
                    "pause" => state.paused = true,
                    "resume" | "step" => state.paused = false,
                    _ => {}
                }
                vec![self.shared.snapshot(&state)]
            }
        };
        self.shared
            .hold
            .send_replace(state.paused || state.flow_paused);
        frames
    }

    /// The output tail as a `snapshot` frame.
    #[must_use]
    pub fn snapshot(&self) -> Frame {
        self.shared.snapshot(&lock(&self.shared.state))
    }

    /// One line on the connector's state.
    #[must_use]
    pub fn analysis(&self) -> String {
        let state = lock(&self.shared.state);
        format!(
            "PTYConnector command={} connected={} paused={} inject={} cols={} rows={} buffer_len={}",
            str_repr(&self.command),
            py_bool(state.connected),
            py_bool(state.paused),
            py_bool(self.inject),
            self.shared.size.cols(),
            self.shared.size.rows(),
            state.buffer.len(),
        )
    }

    /// Changes who may type, and announces it.
    ///
    /// # Errors
    ///
    /// When `mode` is not `open` or `hijack`.
    pub fn set_mode(&self, mode: &str) -> Result<Vec<Frame>, PtyError> {
        let mode = InputMode::from_name(mode).ok_or_else(|| ConfigError::InvalidMode {
            what: "mode",
            value: mode.into(),
        })?;
        let mut state = lock(&self.shared.state);
        state.input_mode = mode;
        Ok(vec![
            worker_hello(mode.as_str()),
            self.shared.snapshot(&state),
        ])
    }

    /// Who may type.
    #[must_use]
    pub fn input_mode(&self) -> InputMode {
        lock(&self.shared.state).input_mode
    }

    /// Empties the screen. A character half read stays pending, so one that
    /// straddles a clear still arrives whole.
    pub fn clear(&self) -> Vec<Frame> {
        let mut state = lock(&self.shared.state);
        state.buffer.clear();
        vec![self.shared.snapshot(&state)]
    }

    #[cfg(test)]
    pub(super) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    #[cfg(test)]
    pub(super) fn parts(&self) -> (&[String], &ResolveOpts, &BTreeMap<String, String>, bool) {
        (&self.args, &self.run_as, &self.extra_env, self.inject)
    }
}

/// Runs `work`, which waits on the system, off the async runtime.
async fn blocking<T: Send + 'static>(
    context: &'static str,
    work: impl FnOnce() -> Result<T, PtyError> + Send + 'static,
) -> Result<T, PtyError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| PtyError::io(context)(std::io::Error::other(err)))?
}

/// The child's environment: the server's, PAM's over it, the user's where
/// neither says, then the configuration's, then the capture variables.
pub(super) fn build_env(
    pam: Option<&BTreeMap<String, String>>,
    user: Option<&ResolvedUser>,
    extra: &BTreeMap<String, String>,
    capture_path: Option<&str>,
    capture_library: Option<&Path>,
    darwin: bool,
) -> BTreeMap<OsString, OsString> {
    let mut env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    let pairs = |vars: &BTreeMap<String, String>| {
        vars.iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect::<Vec<(OsString, OsString)>>()
    };
    env.extend(pam.map(pairs).unwrap_or_default());
    if let Some(user) = user {
        for (key, value) in [
            ("HOME", &user.home),
            ("SHELL", &user.shell),
            ("USER", &user.name),
            ("LOGNAME", &user.name),
        ] {
            env.entry(key.into()).or_insert_with(|| value.into());
        }
    }
    env.extend(pairs(extra));
    if let Some(path) = capture_path {
        env.insert("UTERM_CAPTURE_SOCKET".into(), path.into());
        match capture_library {
            Some(library) if darwin => {
                env.insert("DYLD_INSERT_LIBRARIES".into(), library.into());
                env.insert("DYLD_FORCE_FLAT_NAMESPACE".into(), "1".into());
            }
            Some(library) => {
                env.insert("LD_PRELOAD".into(), library.into());
            }
            None => {}
        }
    }
    env
}

/// Reads the terminal until the child is gone. The reference reads inside
/// `poll_messages`; here a task reads ahead, except while paused.
pub(super) async fn read_loop<R: AsyncRead + Unpin>(shared: Arc<Shared>, mut terminal: R) {
    let mut hold = shared.hold.subscribe();
    let mut buf = vec![0; READ_SIZE];
    loop {
        let released = hold.wait_for(|hold| !*hold).await.is_ok();
        if !released {
            return;
        }
        let read = tokio::select! {
            biased;
            _ = hold.wait_for(|hold| *hold) => continue,
            read = terminal.read(&mut buf) => read,
        };
        match read.ok().and_then(|n| buf.get(..n)) {
            Some(data) if !data.is_empty() => shared.feed(data),
            // Linux reports the last close as EIO, macOS as end of file.
            _ => {
                lock(&shared.state).connected = false;
                return;
            }
        }
    }
}

impl Shared {
    pub(super) fn feed(&self, data: &[u8]) {
        let mut state = lock(&self.state);
        let text = state.decoder.decode(data);
        state.buffer.push(&text);
        state.dirty = true;
    }

    /// Puts the connector where `start` leaves it, with no child.
    #[cfg(test)]
    pub(super) fn attach(&self) {
        let mut state = lock(&self.state);
        state.attached = true;
        state.connected = true;
    }

    #[cfg(test)]
    pub(super) fn disconnect(&self) {
        lock(&self.state).connected = false;
    }

    #[cfg(test)]
    pub(super) fn buffer_len(&self) -> usize {
        lock(&self.state).buffer.len()
    }

    /// `row`/`col` and a false prompt: how this connector's reference spells
    /// them, unlike the capture connector's.
    fn snapshot(&self, state: &State) -> Frame {
        snapshot(
            state.buffer.text(),
            self.size,
            &json!({"row": 0, "col": 0}),
            &Value::Bool(false),
        )
    }
}
