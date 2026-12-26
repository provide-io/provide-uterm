// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `shell` connector: a demonstration that answers a few commands of its
//! own. It is kept in memory and starts no program.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use super::base::{lock, py_bool};
use super::config::Config;
use super::{Connector, ConnectorError, Notice, NoticeWatch, OutputEvent};
use crate::pty::InputMode;
use crate::pycompat::strip;
use crate::screen::pytext::py_split_lines;
use crate::session::{Cursor, PromptDetection, Snapshot};

const COLS: u32 = 80;
const ROWS: u32 = 25;
/// The entries the transcript holds.
const TRANSCRIPT_LIMIT: usize = 10;
/// The longest nickname, in characters.
const MAX_NICKNAME_CHARS: usize = 24;
/// Digits of the screen's hash.
const HASH_CHARS: usize = 16;

const USAGE: &str = "/help /mode open|hijack /clear /nick /say /status /shell /reset";

struct Entry {
    speaker: &'static str,
    text: String,
}

/// What the demonstration remembers.
struct Conversation {
    paused: bool,
    turns: u64,
    nickname: String,
    last_command: Option<String>,
    banner: String,
    transcript: VecDeque<Entry>,
}

impl Conversation {
    fn new() -> Self {
        let mut new = Self {
            paused: false,
            turns: 0,
            nickname: "user".to_owned(),
            last_command: None,
            banner: "Ready. Type /help for commands.".to_owned(),
            transcript: VecDeque::new(),
        };
        new.append("system", "Session online.");
        new.append(
            "session",
            "Use /help, /mode open, /mode hijack, /clear, /status, /reset.",
        );
        new
    }

    fn append(&mut self, speaker: &'static str, text: impl Into<String>) {
        if self.transcript.len() >= TRANSCRIPT_LIMIT {
            self.transcript.pop_front();
        }
        let text = text.into();
        self.transcript.push_back(Entry { speaker, text });
    }

    fn say(&mut self, banner: impl Into<String>, speaker: &'static str, text: impl Into<String>) {
        self.banner = banner.into();
        self.append(speaker, text);
    }

    fn clear(&mut self) {
        self.transcript.clear();
        "Transcript cleared.".clone_into(&mut self.banner);
    }
}

struct State {
    input_mode: InputMode,
    is_connected: bool,
    conversation: Conversation,
}

fn mode_label(mode: InputMode) -> &'static str {
    match mode {
        InputMode::Open => "Shared input",
        InputMode::Hijack => "Exclusive hijack",
    }
}

impl State {
    fn set_mode(&mut self, mode: InputMode) {
        self.input_mode = mode;
        if mode == InputMode::Open {
            self.conversation.paused = false;
        }
        let label = mode_label(mode);
        self.conversation.say(
            format!("Input mode set to {label}."),
            "system",
            format!("mode: {label}"),
        );
    }

    /// Answers a line. The mode, when the line was one that announces it.
    fn answer(&mut self, data: &str) -> Option<InputMode> {
        let text = data.replace('\r', "\n").replace('\t', " ");
        let text = strip(&text);
        let talk = &mut self.conversation;
        if text.is_empty() {
            "Empty input ignored.".clone_into(&mut talk.banner);
            return None;
        }
        talk.turns = talk.turns.saturating_add(1);
        if text.starts_with('/') {
            let (command, argument) = text.split_once(' ').unwrap_or((text, ""));
            talk.last_command = Some(command.to_owned());
            return self.obey(command, strip(argument));
        }
        let entry = format!("{}: {text}", talk.nickname);
        talk.say("Input accepted.", "user", entry);
        talk.append("session", format!("session: received \"{text}\""));
        None
    }

    fn obey(&mut self, command: &str, argument: &str) -> Option<InputMode> {
        let talk = &mut self.conversation;
        match command {
            "/help" => talk.say(
                "Command help printed below.",
                "system",
                "Commands: /help /clear /mode open|hijack /status /nick <name> /say <text> \
                 /shell /reset",
            ),
            "/clear" => talk.clear(),
            "/status" => {
                let status = format!(
                    "mode={} paused={} turns={}",
                    self.input_mode.as_str(),
                    py_bool(talk.paused),
                    talk.turns
                );
                talk.say("Session status printed below.", "system", status);
            }
            "/shell" => talk.say(
                "Shell response appended.",
                "session",
                "This hosted server is the reference implementation.",
            ),
            "/reset" => {
                *talk = Conversation::new();
                "Session reset.".clone_into(&mut talk.banner);
                return Some(self.input_mode);
            }
            "/mode" => {
                let mode = InputMode::from_name(&argument.to_lowercase());
                if let Some(mode) = mode {
                    self.set_mode(mode);
                    return Some(mode);
                }
                talk.say(
                    "Usage: /mode open|hijack",
                    "system",
                    "usage: /mode open|hijack",
                );
            }
            "/nick" if argument.is_empty() => {
                talk.say("Usage: /nick <name>", "system", "usage: /nick <name>");
            }
            "/nick" => {
                let name: String = argument.chars().take(MAX_NICKNAME_CHARS).collect();
                talk.say(
                    format!("Nickname set to {name}."),
                    "system",
                    format!("nickname: {name}"),
                );
                talk.nickname = name;
            }
            "/say" if argument.is_empty() => {
                talk.say("Usage: /say <text>", "system", "usage: /say <text>");
            }
            "/say" => {
                let entry = format!("{}: {argument}", talk.nickname);
                talk.say("Message appended.", "user", entry);
            }
            _ => talk.say(
                format!("Unknown command: {command}"),
                "system",
                format!("unknown command: {command}"),
            ),
        }
        None
    }
}

/// The demonstration a session of type `shell` is.
pub(super) struct Demonstration {
    session_id: String,
    display_name: String,
    state: Mutex<State>,
    watches: Mutex<Vec<Arc<NoticeWatch>>>,
}

pub(super) fn shell(
    session_id: &str,
    display_name: &str,
    config: &Map<String, Value>,
) -> Result<Demonstration, ConnectorError> {
    let config = Config::new("shell", config, &["input_mode"])?;
    Ok(Demonstration {
        session_id: session_id.to_owned(),
        display_name: display_name.to_owned(),
        state: Mutex::new(State {
            input_mode: config.input_mode()?,
            is_connected: false,
            conversation: Conversation::new(),
        }),
        watches: Mutex::default(),
    })
}

impl Demonstration {
    fn tell(&self, notice: Notice<'_>) {
        // Called without the lock: what a watch does is its own business.
        let watches = lock(&self.watches).clone();
        for watch in watches {
            watch(notice);
        }
    }

    fn screen(&self) -> String {
        let state = lock(&self.state);
        let talk = &state.conversation;
        let control = if talk.paused {
            "Paused for hijack"
        } else {
            "Live"
        };
        let mut screen = format!(
            "\x1b[1;36m[{} ({})]\x1b[0m\n{}\n\x1b[32mMode:\x1b[0m {}\n\
             \x1b[32mControl:\x1b[0m {control}\n\x1b[32mHelp:\x1b[0m {USAGE}\n\
             \x1b[33m{}\x1b[0m\n\n\x1b[1mTranscript\x1b[0m\n",
            self.display_name,
            self.session_id,
            "-".repeat(60),
            mode_label(state.input_mode),
            talk.banner,
        );
        for Entry { speaker, text } in &talk.transcript {
            // Writing to a string does not fail.
            let _ = writeln!(screen, "{speaker:>7}: {text}");
        }
        let _ = write!(screen, "\n{}> ", talk.nickname);
        screen
    }
}

#[async_trait]
impl Connector for Demonstration {
    async fn start(&self) -> Result<(), ConnectorError> {
        lock(&self.state).is_connected = true;
        Ok(())
    }

    async fn stop(&self) -> Result<(), ConnectorError> {
        lock(&self.state).is_connected = false;
        Ok(())
    }

    fn is_connected(&self) -> bool {
        lock(&self.state).is_connected
    }

    async fn handle_input(&self, data: &str) -> Result<(), ConnectorError> {
        let announced = lock(&self.state).answer(data);
        if let Some(mode) = announced {
            self.tell(Notice::Mode(mode));
        }
        self.tell(Notice::Repaint);
        Ok(())
    }

    fn handle_control(&self, action: &str) {
        {
            let talk = &mut lock(&self.state).conversation;
            match action {
                "pause" => {
                    talk.paused = true;
                    talk.say(
                        "Exclusive control active. Input is still accepted.",
                        "system",
                        "control: hijack acquired",
                    );
                }
                "resume" => {
                    talk.paused = false;
                    talk.say("Exclusive control released.", "system", "control: released");
                }
                "step" => {
                    talk.turns = talk.turns.saturating_add(1);
                    let entry = format!("control: single step #{}", talk.turns);
                    talk.say("Single-step acknowledged.", "system", entry);
                }
                other => talk.say(
                    format!("Ignored unknown control action: {other}"),
                    "system",
                    format!("control: ignored {other}"),
                ),
            }
        }
        self.tell(Notice::Repaint);
    }

    fn set_mode(&self, mode: &str) -> Result<(), ConnectorError> {
        let mode = InputMode::from_name(mode)
            .ok_or_else(|| ConnectorError::InvalidMode(mode.to_owned()))?;
        lock(&self.state).set_mode(mode);
        self.tell(Notice::Repaint);
        Ok(())
    }

    fn clear(&self) {
        lock(&self.state).conversation.clear();
        self.tell(Notice::Repaint);
    }

    fn snapshot(&self) -> Snapshot {
        let screen = self.screen();
        let lines = py_split_lines(&screen);
        let last = lines.last().map_or(0, |line| line.chars().count());
        let position = |at: usize, side: u32| {
            let last = i64::from(side) - 1;
            i64::try_from(at).unwrap_or(last).min(last)
        };
        let cursor = Cursor {
            x: position(last, COLS),
            y: position(lines.len().saturating_sub(1), ROWS),
        };
        let mut screen_hash = hex::encode(Sha256::digest(&screen));
        screen_hash.truncate(HASH_CHARS);
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        Snapshot {
            screen_hash,
            cursor,
            cols: COLS,
            rows: ROWS,
            cursor_at_end: true,
            captured_at: since.map_or(0.0, |since| since.as_secs_f64()),
            prompt_detected: Some(PromptDetection {
                prompt_id: "shell_prompt".to_owned(),
                ..PromptDetection::default()
            }),
            screen,
            ..Snapshot::default()
        }
    }

    fn analysis(&self) -> String {
        let state = lock(&self.state);
        let talk = &state.conversation;
        format!(
            "[interactive shell analysis — worker: {}]\ninput_mode: {}\npaused: {}\n\
             turn_counter: {}\ntranscript_entries: {}\nlast_command: {}\nprompt_visible: True",
            self.session_id,
            state.input_mode.as_str(),
            py_bool(talk.paused),
            talk.turns,
            talk.transcript.len(),
            talk.last_command.as_deref().unwrap_or("(none)"),
        )
    }

    /// None: nothing puts it out.
    fn events(&self) -> Vec<OutputEvent> {
        Vec::new()
    }

    fn has_screen(&self) -> bool {
        self.is_connected()
    }

    fn add_watch(&self, watch: NoticeWatch) {
        let watch = Arc::new(watch);
        lock(&self.watches).push(Arc::clone(&watch));
        // It has a screen before anything happens.
        watch(Notice::Repaint);
    }
}
