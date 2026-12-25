// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The session connector that serves the shell without another process.

use std::collections::{BTreeMap, VecDeque};
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

use super::context::{AnimatedResult, CommandOutput, ShellContext};
use super::dispatcher::CommandDispatcher;
use super::linebuffer::LineBuffer;
use super::output::{BANNER, CLEAR_SCREEN, PROMPT};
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
    /// A name for people; empty for the session id.
    pub display_name: String,
    /// Entries added to the context's values.
    pub extra_ctx: BTreeMap<String, Value>,
    /// The bindings commands use.
    pub context: ShellContext,
}

#[derive(Default)]
struct State {
    connected: bool,
    welcomed: bool,
    flow_paused: bool,
    buffer: LineBuffer,
    pending: VecDeque<Frame>,
    /// The last output, which a fresh viewer's snapshot shows.
    last_screen: String,
}

/// The state shared with a playing animation.
#[derive(Default)]
struct Shared(Mutex<State>);

impl Shared {
    /// The state. No code panics while holding it, so a poisoned lock holds a
    /// good state all the same. Never held across an await.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a frame if there is room.
    fn offer(&self, text: &str) -> bool {
        let mut state = self.lock();
        if state.pending.len() >= MAX_PENDING_FRAMES {
            return false;
        }
        text.clone_into(&mut state.last_screen);
        state.pending.push_back(term(text));
        true
    }

    /// Plays an animation until it ends or `cancelled` resolves, then queues
    /// the prompt.
    async fn play(&self, animation: AnimatedResult, mut cancelled: oneshot::Receiver<()>) {
        let (shortest, longest) = FRAME_DELAY_RANGE;
        let delay = if animation.fps > 0.0 {
            Duration::from_secs_f64((1.0 / animation.fps).clamp(shortest, longest))
        } else {
            DEFAULT_FRAME_DELAY
        };
        'playing: loop {
            for text in &animation.frames {
                loop {
                    if timeout(delay, &mut cancelled).await.is_ok() {
                        break 'playing;
                    }
                    if self.offer(text) {
                        break;
                    }
                }
            }
            if !animation.looped || animation.frames.is_empty() {
                break;
            }
        }
        let mut state = self.lock();
        // Room beyond the frames' for the prompts of animations replaced
        // while nobody polls.
        if state.pending.len() < 2 * MAX_PENDING_FRAMES {
            state.pending.push_back(term(PROMPT));
        }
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
    /// Dropping it cancels the animation last started.
    animation: Mutex<Option<oneshot::Sender<()>>>,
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
            dispatcher: CommandDispatcher::new(context),
            shared: Arc::default(),
            animation: Mutex::default(),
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
    }

    /// Disconnects, and cancels a playing animation.
    pub fn stop(&self) {
        self.shared.lock().connected = false;
        self.replace_animation(None);
    }

    /// Whether the session is connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.shared.lock().connected
    }

    /// The welcome on the first call after connecting, then what an animation
    /// queued. With nothing queued, waits [`POLL_DELAY`] first.
    pub async fn poll_messages(&self) -> Vec<Frame> {
        {
            let mut state = self.shared.lock();
            if !state.connected || state.flow_paused {
                return Vec::new();
            }
            if !mem::replace(&mut state.welcomed, true) {
                return vec![worker_hello("open"), term(format!("{BANNER}{PROMPT}"))];
            }
            if !state.pending.is_empty() {
                return mem::take(&mut state.pending).into();
            }
        }
        sleep(POLL_DELAY).await;
        Vec::new()
    }

    /// Processes keystrokes, runs the lines they complete, and returns the
    /// output. An animation is queued for [`poll_messages`](Self::poll_messages)
    /// instead.
    pub async fn handle_input(&self, data: &str) -> Vec<Frame> {
        let (echo, completed) = {
            let mut state = self.shared.lock();
            state.buffer.feed(data);
            (state.buffer.take_echo(), state.buffer.take_completed())
        };
        let mut output = Vec::new();
        if !echo.is_empty() {
            output.push(echo);
        }
        for line in completed {
            // Not the line itself, which may hold a secret (`kv set`).
            provide_telemetry::get_logger(Some("uterm.shell"))
                .debug(&format!("ushell_dispatch line_bytes={}", line.len()));
            match self.dispatcher.dispatch(&line).await {
                CommandOutput::Text(text) => output.extend(text),
                CommandOutput::Animated(animation) => self.animate(animation),
            }
        }
        if let Some(last) = output.last() {
            self.shared.lock().last_screen.clone_from(last);
        }
        output.into_iter().map(term).collect()
    }

    /// Plays an animation in place of the one playing.
    pub(super) fn animate(&self, animation: AnimatedResult) {
        let (cancel, cancelled) = oneshot::channel();
        self.replace_animation(Some(cancel));
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move { shared.play(animation, cancelled).await });
    }

    fn replace_animation(&self, cancel: Option<oneshot::Sender<()>>) {
        let mut animation = self
            .animation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *animation = cancel;
    }

    /// Handles a control action: `flow_pause` and `flow_resume` withhold and
    /// release polled output, `snapshot_request` returns a snapshot. The rest
    /// is ignored, the hijack actions among it: the shell is always
    /// interactive.
    pub fn handle_control(&self, action: &str) -> Vec<Frame> {
        match action {
            "flow_pause" => self.shared.lock().flow_paused = true,
            "flow_resume" => self.shared.lock().flow_paused = false,
            "snapshot_request" => return vec![self.snapshot()],
            _ => {}
        }
        Vec::new()
    }

    /// A snapshot: the last output if there was any, else the prompt line.
    #[must_use]
    pub fn snapshot(&self) -> Frame {
        let state = self.shared.lock();
        let current = state.buffer.current_line();
        let screen = if state.last_screen.is_empty() {
            format!("ushell {}\r\n{PROMPT}{current}", self.session_id)
        } else {
            state.last_screen.clone()
        };
        let x = PROMPT.chars().count() + current.chars().count();
        let (cols, rows) = SNAPSHOT_SIZE;
        frame([
            ("type", json!("snapshot")),
            ("screen_hash", json!(screen_hash(&screen))),
            ("screen", Value::String(screen)),
            ("cursor", json!({"x": x, "y": 1})),
            ("cols", json!(cols)),
            ("rows", json!(rows)),
            ("cursor_at_end", json!(true)),
            ("has_trailing_space", json!(false)),
            ("prompt_detected", json!({"prompt_id": "ushell_prompt"})),
            ("ts", json!(now())),
        ])
    }

    /// The state, for people. In place of the names in the Python sandbox,
    /// those in the context.
    #[must_use]
    pub fn analysis(&self) -> String {
        let names = self.dispatcher.context().names().into_iter();
        let names: Value = names.filter(|name| !name.starts_with("__")).collect();
        let state = self.shared.lock();
        [
            format!("[ushell analysis — session: {}]", self.session_id),
            format!("connected: {}", repr_value(&json!(state.connected))),
            format!("current_line: {}", str_repr(state.buffer.current_line())),
            format!("context_names: {}", repr_value(&names)),
        ]
        .join("\n")
    }

    /// Drops the line being typed and clears the screen.
    pub fn clear(&self) -> Vec<Frame> {
        self.shared.lock().buffer.clear();
        vec![term(format!("{CLEAR_SCREEN}{PROMPT}"))]
    }

    /// Accepts a mode, which changes nothing, and advertises it.
    #[must_use]
    pub fn set_mode(&self, mode: &str) -> Vec<Frame> {
        vec![worker_hello(mode)]
    }
}
