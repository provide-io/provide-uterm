// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The session connector that serves the shell without another process.

use crate::pty::InputMode;
use std::collections::{BTreeMap, VecDeque};
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use tokio::sync::oneshot::{self, error::TryRecvError};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use super::context::{AnimatedResult, CommandOutput, ShellContext};
use super::dispatcher::CommandDispatcher;
use super::kept::KeptScreen;
use super::linebuffer::LineBuffer;
use super::output::{BANNER, CLEAR_SCREEN, PROMPT};
use super::web::Web;
use crate::pycompat::{repr_value, str_repr};

/// How long an idle [`UshellConnector::poll_messages`] waits.
pub const POLL_DELAY: Duration = Duration::from_millis(50);
/// The most animation frames queued. Past it the animation waits for the
/// next poll.
pub const MAX_PENDING_FRAMES: usize = 256;

/// The protocol versions advertised to the hub.
const PROTOCOL_VERSION: u32 = 1;
/// The delay between frames when an animation has no speed.
const DEFAULT_FRAME_DELAY: Duration = Duration::from_millis(100);
/// The bounds of the delay between frames, in seconds.
const FRAME_DELAY_RANGE: (f64, f64) = (0.001, 3600.0);
/// A completed line that is Ctrl+C.
const CTRL_C: &str = "\x03";
/// The size a snapshot reports.
const SNAPSHOT_SIZE: (u32, u32) = (80, 24);

/// A worker-protocol frame.
pub type Frame = Map<String, Value>;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn frame<const N: usize>(fields: [(&str, Value); N]) -> Frame {
    let fields = fields.into_iter();
    fields.map(|(key, value)| (key.to_owned(), value)).collect()
}

fn term(data: impl Into<String>) -> Frame {
    frame([
        ("type", json!("term")),
        ("data", Value::String(data.into())),
        ("ts", json!(now())),
    ])
}

fn worker_hello(input_mode: &str) -> Frame {
    let version = PROTOCOL_VERSION;
    frame([
        ("type", json!("worker_hello")),
        ("input_mode", json!(input_mode)),
        ("ts", json!(now())),
        (
            "protocol",
            json!({"min": version, "max": version, "preferred": version}),
        ),
    ])
}

/// A short hash of a screen (FNV-1a), for telling snapshots apart.
fn screen_hash(screen: &str) -> String {
    let hash = screen
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let mut digits = hash.to_string();
    digits.truncate(16);
    digits
}

/// Configuration of a [`UshellConnector`].
#[derive(Clone, Default)]
pub struct ConnectorConfig {
    /// Who may type when the session starts.
    pub input_mode: InputMode,
    /// A name for people; empty for the session id.
    pub display_name: String,
    /// Entries added to the context's values.
    pub extra_ctx: BTreeMap<String, Value>,
    /// The bindings commands use.
    pub context: ShellContext,
    /// Where `fetch`, `render` and `cast` may go.
    pub web: Web,
}

/// A frame that waits to be polled.
struct Waiting {
    frame: Frame,
    /// Whether it is of an animation, with which it goes.
    is_drawn: bool,
}

#[derive(Default)]
struct State {
    input_mode: InputMode,
    connected: bool,
    welcomed: bool,
    flow_paused: bool,
    buffer: LineBuffer,
    pending: VecDeque<Waiting>,
    /// What was handed out so far, for whoever comes late. Not what still waits:
    /// nobody has seen that, and everybody is going to.
    shown: KeptScreen,
    /// Dropping it ends the animation last started.
    animation: Option<oneshot::Sender<()>>,
}

impl State {
    fn show(&mut self, text: String) -> Frame {
        self.shown.add(&text);
        term(text)
    }

    /// Ends the animation, if there is one, and drops what it drew and nobody has
    /// seen yet. Whoever ends it has the prompt or the next frames to show.
    fn stop_animation(&mut self) {
        self.animation = None;
        self.pending.retain(|waiting| !waiting.is_drawn);
    }

    /// What there is to be seen since the last time, if somebody may see it now.
    fn take(&mut self) -> Vec<Frame> {
        if !self.connected || self.flow_paused {
            return Vec::new();
        }
        if !mem::replace(&mut self.welcomed, true) {
            return vec![
                worker_hello(self.input_mode.as_str()),
                self.show(format!("{BANNER}{PROMPT}")),
            ];
        }
        let pending = mem::take(&mut self.pending);
        let frames: Vec<Frame> = pending.into_iter().map(|waiting| waiting.frame).collect();
        for text in frames.iter().filter_map(|frame| frame["data"].as_str()) {
            self.shown.add(text);
        }
        frames
    }
}

/// The state shared with a playing animation.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Told whenever there is something to be polled.
    ready: Notify,
}

/// Whether an animation was ended.
fn is_over(cancelled: &mut oneshot::Receiver<()>) -> bool {
    !matches!(cancelled.try_recv(), Err(TryRecvError::Empty))
}

impl Shared {
    /// The state. No code panics while holding it, so a poisoned lock holds a
    /// good state all the same. Never held across an await.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues output, unless `may` says no when it is asked under the lock.
    fn offer(&self, text: &str, is_drawn: bool, may: impl FnOnce(&State) -> bool) -> bool {
        let mut state = self.lock();
        if !may(&state) {
            return false;
        }
        let frame = term(text);
        state.pending.push_back(Waiting { frame, is_drawn });
        self.ready.notify_one();
        true
    }

    /// Plays an animation until it ends, and then queues the prompt, or until
    /// `cancelled` resolves.
    async fn play(&self, animation: AnimatedResult, mut cancelled: oneshot::Receiver<()>) {
        let (shortest, longest) = FRAME_DELAY_RANGE;
        let delay = if animation.fps > 0.0 {
            Duration::from_secs_f64((1.0 / animation.fps).clamp(shortest, longest))
        } else {
            DEFAULT_FRAME_DELAY
        };
        loop {
            for text in &animation.frames {
                loop {
                    if timeout(delay, &mut cancelled).await.is_ok() {
                        return;
                    }
                    let has_room = |state: &State| state.pending.len() < MAX_PENDING_FRAMES;
                    if self.offer(text, true, |state| {
                        has_room(state) && !is_over(&mut cancelled)
                    }) {
                        break;
                    }
                }
            }
            if !animation.looped || animation.frames.is_empty() {
                break;
            }
        }
        self.offer(PROMPT, true, |_| !is_over(&mut cancelled));
    }
}

/// An interactive shell session that needs no other process.
///
/// All methods take `&self` and may be called concurrently. Animations play in
/// a Tokio task that ends with the connector.
pub struct UshellConnector {
    session_id: String,
    display_name: String,
    dispatcher: CommandDispatcher,
    shared: Arc<Shared>,
}

impl Drop for UshellConnector {
    fn drop(&mut self) {
        self.shared.lock().stop_animation();
    }
}

impl UshellConnector {
    /// A connector for a session, not yet connected.
    #[must_use]
    pub fn new(session_id: &str, config: ConnectorConfig) -> Self {
        let mut context = config.context;
        context.values.extend(config.extra_ctx);
        let display_name = if config.display_name.is_empty() {
            session_id.to_owned()
        } else {
            config.display_name
        };
        Self {
            session_id: session_id.to_owned(),
            display_name,
            dispatcher: CommandDispatcher::with_web(context, config.web),
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    input_mode: config.input_mode,
                    ..State::default()
                }),
                ..Shared::default()
            }),
        }
    }

    /// The name for people.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// Connects.
    pub fn start(&self) {
        self.shared.lock().connected = true;
        self.shared.ready.notify_one();
    }

    /// Disconnects, and ends a playing animation.
    pub fn stop(&self) {
        let mut state = self.shared.lock();
        state.connected = false;
        state.stop_animation();
    }

    /// Whether the session is connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.shared.lock().connected
    }

    /// The welcome on the first call after connecting, then what
    /// [`type_keys`](Self::type_keys) and an animation queued. With nothing
    /// queued, waits [`POLL_DELAY`] first.
    pub async fn poll_messages(&self) -> Vec<Frame> {
        let frames = {
            let mut state = self.shared.lock();
            let frames = state.take();
            if !frames.is_empty() || !state.connected || state.flow_paused {
                return frames;
            }
            frames
        };
        sleep(POLL_DELAY).await;
        frames
    }

    /// What there is to be polled, at once.
    pub(crate) fn take(&self) -> Vec<Frame> {
        self.shared.lock().take()
    }

    /// Resolves when there is something to be polled, if nobody else waits.
    pub(crate) async fn ready(&self) {
        self.shared.ready.notified().await;
    }

    /// Processes keystrokes, runs the lines they complete, and returns the
    /// output. An animation is queued for [`poll_messages`](Self::poll_messages)
    /// instead.
    pub async fn handle_input(&self, data: &str) -> Vec<Frame> {
        let mut output = Vec::new();
        self.run(data, |text| output.push(text)).await;
        let mut state = self.shared.lock();
        output.into_iter().map(|text| state.show(text)).collect()
    }

    /// Processes keystrokes, and queues the output as it comes: the echo before the
    /// command has an answer.
    pub async fn type_keys(&self, data: &str) {
        let queue = |text: String| {
            self.shared.offer(&text, false, |_| true);
        };
        self.run(data, queue).await;
    }

    /// Carries out what was typed, and calls `show` with each output.
    async fn run(&self, data: &str, mut show: impl FnMut(String) + Send) {
        let (echo, completed) = {
            let mut state = self.shared.lock();
            state.buffer.feed(data);
            (state.buffer.take_echo(), state.buffer.take_completed())
        };
        if !echo.is_empty() {
            show(echo);
        }
        for line in completed {
            if line == CTRL_C {
                self.shared.lock().stop_animation();
            }
            // Not the line itself, which may hold a secret (`kv set`).
            provide_telemetry::get_logger(Some("uterm.shell"))
                .debug(&format!("ushell_dispatch line_bytes={}", line.len()));
            match self.dispatcher.dispatch(&line).await {
                CommandOutput::Text(text) => text.into_iter().for_each(&mut show),
                CommandOutput::Animated(animation) => self.animate(animation),
            }
        }
    }

    /// Plays an animation in place of the one playing.
    pub(super) fn animate(&self, animation: AnimatedResult) {
        let (cancel, cancelled) = oneshot::channel();
        {
            let mut state = self.shared.lock();
            state.stop_animation();
            if !state.connected {
                return;
            }
            state.animation = Some(cancel);
        }
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move { shared.play(animation, cancelled).await });
    }

    /// Handles a control action: `flow_pause` and `flow_resume` withhold and
    /// release polled output, `snapshot_request` returns a snapshot. The rest
    /// is ignored, the hijack actions among it: the shell is always
    /// interactive.
    #[must_use]
    pub fn handle_control(&self, action: &str) -> Vec<Frame> {
        match action {
            "flow_pause" => self.shared.lock().flow_paused = true,
            "flow_resume" => {
                self.shared.lock().flow_paused = false;
                self.shared.ready.notify_one();
            }
            "snapshot_request" => return vec![self.snapshot()],
            _ => {}
        }
        Vec::new()
    }

    /// A snapshot: all that was shown and can still be seen, as it was written.
    /// Empty before the welcome was polled.
    #[must_use]
    pub fn snapshot(&self) -> Frame {
        let state = self.shared.lock();
        let current = state.buffer.current_line();
        let screen = state.shown.text().to_owned();
        let (x, y) = if screen.is_empty() {
            (0, 0)
        } else {
            (PROMPT.chars().count() + current.chars().count(), 1)
        };
        let (cols, rows) = SNAPSHOT_SIZE;
        frame([
            ("type", json!("snapshot")),
            ("screen_hash", json!(screen_hash(&screen))),
            ("screen", Value::String(screen)),
            ("cursor", json!({"x": x, "y": y})),
            ("cols", json!(cols)),
            ("rows", json!(rows)),
            ("cursor_at_end", json!(true)),
            ("has_trailing_space", json!(false)),
            ("prompt_detected", json!({"prompt_id": "ushell_prompt"})),
            ("ts", json!(now())),
        ])
    }

    /// The state, for people.
    #[must_use]
    pub fn analysis(&self) -> String {
        let state = self.shared.lock();
        [
            format!("[ushell analysis — session: {}]", self.session_id),
            format!("connected: {}", repr_value(&json!(state.connected))),
            format!("current_line: {}", str_repr(state.buffer.current_line())),
        ]
        .join("\n")
    }

    /// Drops the line being typed and clears the screen.
    #[must_use]
    pub fn clear(&self) -> Vec<Frame> {
        let mut state = self.shared.lock();
        state.buffer.clear();
        vec![state.show(format!("{CLEAR_SCREEN}{PROMPT}"))]
    }

    /// Retains the mode for the welcome and advertises it to the hub.
    #[must_use]
    pub fn set_mode(&self, mode: InputMode) -> Vec<Frame> {
        self.shared.lock().input_mode = mode;
        vec![worker_hello(mode.as_str())]
    }
}
