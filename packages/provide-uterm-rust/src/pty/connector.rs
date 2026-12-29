// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A shell in a local PTY. Reference `connector.py`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pty_process::OwnedWritePty;
use serde_json::{json, Map, Value};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::captureframe::SocketMode;
use super::config::{
    check_keys, id, size, take_args, take_env, take_required, take_run_as, take_string, truthy,
};
use super::frame::{py_bool, snapshot, worker_hello, TailBuffer};
use super::input::WaitingInput;
use super::socketutil::stopped;
use super::spawn::{self, Spawn, Stop};
use super::{
    child_environment, lock, validate_args, validate_command, validate_env, validate_username,
    warn, Additions, CaptureSocket, ConfigError, Frame, InputMode, PamBackend, PamSession,
    PtyError, ResolveOpts, ResolvedUser, StubPamBackend, TerminalSize, UidMap, DEFAULT_PAM_SERVICE,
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
/// Reads that wait for whoever taps the output. Then the program waits.
const TAPPED_READS: usize = 16;
/// How long a child has to act on the hangup before it is killed: time to
/// save shell history or an editor's swap file.
const STOP_GRACE: Duration = Duration::from_secs(1);

/// How long to drain after exit or a failed write if the terminal stays open.
const LAST_OUTPUT: Duration = Duration::from_secs(2);

struct State {
    /// Between `start` and `stop`.
    attached: bool,
    /// The child still has the terminal open.
    connected: bool,
    /// Somebody holds the hijack. That stops nothing here: the hub lets only
    /// the holder type then, who types to this program and reads its answers.
    paused: bool,
    flow_paused: bool,
    dirty: bool,
    buffer: TailBuffer,
    decoder: Utf8Decoder,
    input_mode: InputMode,
}

/// What the tasks at the terminal share with the connector.
pub(super) struct Shared {
    state: Mutex<State>,
    size: TerminalSize,
    /// True while nothing may be read: the terminal's buffer then fills and
    /// the child blocks, which is the point of backpressure.
    hold: watch::Sender<bool>,
    input: WaitingInput,
    /// True once a write has found the child gone. What it said last is then
    /// read whatever holds it back, as nobody asks for it after the end.
    gone: watch::Sender<bool>,
    /// True once stopping, to interrupt a blocked write.
    closed: watch::Sender<bool>,
}

struct Running {
    reader: AbortOnDrop,
    supervisor: JoinHandle<()>,
    stop: oneshot::Sender<Stop>,
    /// Gives the terminal back once stopping.
    writer: AbortOnDrop<OwnedWritePty>,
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

/// Where a program's output goes besides the screen kept here.
pub(super) type Tap = mpsc::Sender<Vec<u8>>;

struct AbortOnDrop<T = ()>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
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
    tap: Mutex<Option<Tap>>,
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
                size: size(&config, TerminalSize::DEFAULT)?,
                hold: watch::Sender::new(false),
                input: WaitingInput::default(),
                gone: watch::Sender::new(false),
                closed: watch::Sender::new(false),
            }),
            running: tokio::sync::Mutex::default(),
            tap: Mutex::default(),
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

    /// The size of the terminal.
    #[must_use]
    pub fn size(&self) -> TerminalSize {
        self.shared.size
    }

    /// The program that is run.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// What the program of the next start prints, byte for byte. It waits when
    /// this is not read, and this ends with it.
    pub(crate) fn tap(&self) -> mpsc::Receiver<Vec<u8>> {
        let (tap, output) = mpsc::channel(TAPPED_READS);
        *lock(&self.tap) = Some(tap);
        output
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
        let env = child_environment(
            std::env::vars_os(),
            Additions {
                pam: pam.as_ref().map(PamSession::env),
                user: user.as_ref(),
                configured: Some(&self.extra_env),
                capture_socket: capture.as_ref().map(Capture::path),
                capture_library: capture_library().as_deref(),
                darwin: cfg!(target_os = "macos"),
            },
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
        self.shared.gone.send_replace(false);
        self.shared.input.clear();
        {
            let mut state = lock(&self.shared.state);
            state.attached = true;
            state.connected = true;
            self.shared.hold(&state);
        }
        let (stop, stopping) = oneshot::channel();
        let tap = lock(&self.tap).take();
        // Scope this notice to one start. A previous supervisor must never
        // end the reader of a later program on the same connector.
        let (finished, exited) = oneshot::channel();
        let reader = read_loop(Arc::clone(&self.shared), spawned.reader, tap, async {
            let _ = exited.await;
        });
        let writer = write_loop(Arc::clone(&self.shared), spawned.writer);
        *running = Some(Running {
            reader: AbortOnDrop(tokio::spawn(reader)),
            supervisor: tokio::spawn(async move {
                spawn::supervise(spawned.child, spawned.far_end, stopping).await;
                let _ = finished.send(());
            }),
            stop,
            writer: AbortOnDrop(tokio::spawn(writer)),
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
            mut writer,
            capture,
            pam,
        } = running;
        reader.0.abort();
        // The reader holds the terminal open until it is gone.
        let _ = (&mut reader.0).await;
        let terminal = (&mut writer.0).await.ok();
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
            if let Err(_err) = socket.stop().await {
                warn("pty_capture_socket_cleanup_failed");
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

    /// A `snapshot` if there is output since the last poll, unless
    /// backpressure holds it.
    /// Output a child left behind when it exited is still delivered.
    pub fn poll_messages(&self) -> Vec<Frame> {
        let mut state = lock(&self.shared.state);
        let held = state.flow_paused && state.connected;
        if !state.attached || held || !state.dirty {
            return Vec::new();
        }
        state.dirty = false;
        vec![self.shared.snapshot(&state)]
    }

    /// Types `data` into the terminal and returns a snapshot. What the terminal
    /// does not take in yet waits for the child to read, up to a limit.
    pub fn handle_input(&self, data: &str) -> Vec<Frame> {
        self.type_in(data.as_bytes());
        vec![self.snapshot()]
    }

    /// Types `data` into the terminal, as [`Self::handle_input`] does.
    pub(crate) fn type_in(&self, data: &[u8]) {
        if self.is_connected() && !self.shared.input.push(data) {
            warn("pty_input_dropped");
        }
    }

    /// `pause`, `resume` and `step` are the lease holder's; they stop nothing
    /// here and answer with a snapshot. `flow_pause` and `flow_resume` are
    /// backpressure: they stop the output, and say nothing, since a snapshot
    /// would add to the congestion.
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
        self.shared.hold(&state);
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

/// Reads the terminal until the child is gone. The reference reads inside
/// `poll_messages`; here a task reads ahead, except while paused or while a tap
/// is full.
pub(super) async fn read_loop<R: AsyncRead + Unpin>(
    shared: Arc<Shared>,
    terminal: R,
    tap: Option<Tap>,
    exited: impl std::future::Future<Output = ()>,
) {
    let mut gone = shared.gone.subscribe();
    // A background writer can keep the slave open after the program exits.
    // Give the reader a full drain interval once flow control permits it.
    let drained = async {
        exited.await;
        let mut hold = shared.hold.subscribe();
        loop {
            let _ = hold.wait_for(|held| !*held).await;
            tokio::select! {
                _ = hold.wait_for(|held| *held) => {}
                () = tokio::time::sleep(LAST_OUTPUT) => return,
            }
        }
    };
    let given_up = async {
        // The sender lives as long as `shared`.
        let _ = gone.wait_for(|gone| *gone).await;
        tokio::time::sleep(LAST_OUTPUT).await;
    };
    tokio::select! {
        biased;
        () = read_to_the_end(&shared, terminal, tap) => {}
        () = given_up => {}
        () = drained => {}
    }
    lock(&shared.state).connected = false;
}

async fn read_to_the_end<R: AsyncRead + Unpin>(shared: &Shared, mut terminal: R, tap: Option<Tap>) {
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
            Some(data) if !data.is_empty() => {
                shared.feed(data);
                if let Some(tap) = &tap {
                    // Nobody may want it any more.
                    let _ = tap.send(data.to_vec()).await;
                }
            }
            // Linux reports the last close as EIO, macOS as end of file.
            _ => return,
        }
    }
}

/// Types into the terminal until the child is gone or the connector stops.
pub(super) async fn write_loop<W: AsyncWrite + Unpin>(shared: Arc<Shared>, mut terminal: W) -> W {
    let mut closed = shared.closed.subscribe();
    tokio::select! {
        () = stopped(&mut closed) => {}
        // The terminal fails the moment the child exits.
        _ = shared.input.write_to(&mut terminal) => {
            let state = lock(&shared.state);
            shared.gone.send_replace(true);
            shared.hold(&state);
        }
    }
    terminal
}

impl Shared {
    /// Holds the reading while there is backpressure and the child is there.
    fn hold(&self, state: &State) {
        let gone = *self.gone.borrow();
        self.hold.send_replace(state.flow_paused && !gone);
    }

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

    /// `row`/`col`: how this connector's reference spells them, unlike the
    /// capture connector's.
    fn snapshot(&self, state: &State) -> Frame {
        snapshot(state.buffer.text(), self.size, &json!({"row": 0, "col": 0}))
    }
}
