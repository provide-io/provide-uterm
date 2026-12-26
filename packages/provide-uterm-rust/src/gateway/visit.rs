// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What somebody sees who came in through an SSH gateway: who they are, which
//! sessions they may open, and then the one they chose.
//!
//! This is written against a reader and a writer, which `login` makes of an SSH
//! channel, and [`Doors`], which are those of the server.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use provide_telemetry::get_logger;
use serde_json::{Map, Value};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use super::pump::{ClientReader, ClientWriter};
use super::server_client::{Doors, Person, Refusal, Visitor};
use super::LOGGER;
use crate::colors::{apply_color_mode, ColorMode};
use crate::controlchannel::{encode_terminal_data, Chunk, Decoder, DecoderOptions};
use crate::serverauth::gateway_pass::KEY_ENDED_CLOSE_CODE;
use crate::serverauth::ssh_key_text::without_controls;
use crate::transports::Utf8Decoder;

/// How long somebody may look at the list of sessions.
const CHOICE_TIMEOUT: Duration = Duration::from_secs(300);
const RECONNECT_DELAY: Duration = Duration::from_secs(3);
const MAX_RECONNECTS: u32 = 12;
/// A connection that lasted this long was one: the attempts are counted anew.
const STEADY: Duration = Duration::from_secs(60);
/// How much is typed into a session in one message; the server takes 10,000.
const MAX_TYPED_CHARS: usize = 4096;
/// How often the server is asked for a sign of life, and how long it has for it.
const PING_EVERY: Duration = Duration::from_secs(20);
/// How long the closing handshake may take.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
/// The most lines a terminal is taken to have.
const MAX_ROWS: u32 = 1000;
const MAX_DIGITS: usize = 6;

const NORMAL: u16 = 1000;
const NOT_ALLOWED: u16 = 1008;

const CTRL_C: u8 = 0x03;
const CTRL_D: u8 = 0x04;
const ESCAPE: u8 = 0x1b;

const CANNOT_ASK: &str = "The server cannot be asked at the moment. Please try again later.";
const NO_SSH_LOGIN: &str = "This server has no SSH login.";
const NOT_LET_IN: &str = "The server does not let you in with this key.";
const NO_SESSIONS: &str = "There is no session that you may open.";
const LOST: &str = "The connection to the server is lost. Trying again; Ctrl-C leaves.";
const NOT_OPENED: &str = "The session cannot be opened.";

/// Reset, clear and home: the state a snapshot is painted from.
const PREAMBLE: &str = "\x1b[!p\x1b[2J\x1b[H";

/// How long a visit waits for what.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pace {
    pub(super) choice_timeout: Duration,
    pub(super) reconnect_delay: Duration,
    pub(super) steady: Duration,
    pub(super) ping_every: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            choice_timeout: CHOICE_TIMEOUT,
            reconnect_delay: RECONNECT_DELAY,
            steady: STEADY,
            ping_every: PING_EVERY,
        }
    }
}

/// The terminal of the visitor.
pub(super) struct Terminal<R, W> {
    pub(super) reader: R,
    pub(super) writer: W,
    /// Its height now.
    pub(super) rows: Arc<AtomicU32>,
    pub(super) color_mode: ColorMode,
}

/// Why a visit is over before its session has ended.
impl Refusal {
    /// What the visitor is told.
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::NoAnswer => CANNOT_ASK,
            Self::NoSshLogin => NO_SSH_LOGIN,
            Self::NotLetIn => NOT_LET_IN,
            Self::NotOpened => NOT_OPENED,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The visitor has gone; nothing went wrong.
    Left,
    Refused(Refusal),
}

impl From<Refusal> for End {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// Takes somebody to the session `wanted`, or to one they choose. Returns the
/// exit status.
pub(super) async fn visit<D, R, W>(
    doors: &D,
    visitor: &Visitor,
    wanted: &str,
    terminal: Terminal<R, W>,
    pace: Pace,
) -> u32
where
    D: Doors,
    R: ClientReader,
    W: ClientWriter,
{
    let mut visit = Visit {
        doors,
        visitor,
        pace,
        keyboard: Keyboard {
            reader: terminal.reader,
            typed: VecDeque::new(),
            decoder: Utf8Decoder::default(),
        },
        screen: Screen {
            writer: terminal.writer,
            rows: terminal.rows,
            color_mode: terminal.color_mode,
            painted: false,
        },
    };
    let text = match visit.run(wanted).await {
        Ok(status) => return status,
        Err(End::Left) => return 0,
        Err(End::Refused(refusal)) => refusal.text(),
    };
    let _ = visit.screen.say(text).await;
    1
}

struct Visit<'a, D, R, W> {
    doors: &'a D,
    visitor: &'a Visitor,
    pace: Pace,
    keyboard: Keyboard<R>,
    screen: Screen<W>,
}

impl<D: Doors, R: ClientReader, W: ClientWriter> Visit<'_, D, R, W> {
    async fn run(&mut self, wanted: &str) -> Result<u32, End> {
        let person = self.doors.person(self.visitor).await?;
        let subject = without_controls(&person.subject);
        let role = without_controls(&person.role);
        let greeting = format!("Signed in as {subject} ({role})");
        self.screen.say(&greeting).await?;
        if let Some(session_id) = self.choose(&person, wanted).await? {
            return self.stay(session_id).await;
        }
        self.screen.say(NO_SESSIONS).await?;
        Ok(1)
    }

    // --- choosing ---

    /// The session to open.
    async fn choose<'p>(
        &mut self,
        person: &'p Person,
        wanted: &str,
    ) -> Result<Option<&'p str>, End> {
        let sessions = &person.sessions;
        if let Some(session) = sessions.iter().find(|session| session.id == wanted) {
            return Ok(Some(&session.id));
        }
        if sessions.is_empty() {
            return Ok(None);
        }
        // The same for a name that is no session and for one they may not open.
        self.screen.say("The sessions you may open:").await?;
        for (number, session) in (1..).zip(sessions) {
            let (name, id) = (
                without_controls(&session.name),
                without_controls(&session.id),
            );
            let mut line = format!("{number:4}  {name}");
            if id != name {
                line.extend(["  (", id.as_str(), ")"]);
            }
            self.screen.say(&line).await?;
        }
        let deadline = Instant::now() + self.pace.choice_timeout;
        let choice = tokio::time::timeout_at(deadline, self.ask(sessions.len())).await;
        let Ok(choice) = choice else {
            self.screen.say("").await?;
            return Err(End::Left);
        };
        Ok(sessions.get(choice?).map(|session| session.id.as_str()))
    }

    /// Asks until one of so many is chosen, counted from zero.
    async fn ask(&mut self, sessions: usize) -> Result<usize, End> {
        loop {
            self.screen.write("Number, or q to leave: ").await?;
            let answer = self.line().await?;
            if answer == "q" {
                return Err(End::Left);
            }
            if let Some(index) = answer.parse().ok().and_then(|n: usize| n.checked_sub(1)) {
                if index < sessions {
                    return Ok(index);
                }
            }
        }
    }

    /// A number or `q`, as far as Enter. What was typed after it is kept.
    async fn line(&mut self) -> Result<String, End> {
        let mut line = String::new();
        loop {
            let key = self.keyboard.key().await?;
            match key {
                b'\r' | b'\n' => {
                    if key == b'\r' && self.keyboard.typed.front() == Some(&b'\n') {
                        self.keyboard.typed.pop_front();
                    }
                    self.screen.write("\r\n").await?;
                    return Ok(line);
                }
                CTRL_C | CTRL_D => {
                    self.screen.write("\r\n").await?;
                    return Err(End::Left);
                }
                0x08 | 0x7f => {
                    if line.pop().is_some() {
                        self.screen.write("\x08 \x08").await?;
                    }
                }
                _ => {
                    let first = key == b'q' && line.is_empty();
                    let digit = key.is_ascii_digit() && line != "q" && line.len() < MAX_DIGITS;
                    if first || digit {
                        line.push(char::from(key));
                        self.screen.write(&char::from(key).to_string()).await?;
                    }
                }
            }
        }
    }

    // --- the session ---

    /// Keeps the visitor in the session, across lost connections, until it or
    /// they end.
    async fn stay(&mut self, session_id: &str) -> Result<u32, End> {
        let mut lost = 0;
        loop {
            let began = Instant::now();
            let closed = match self.doors.open(self.visitor, session_id).await {
                Ok(socket) => self.relay(socket).await?,
                Err(Refusal::NoAnswer) => Closed::default(),
                Err(refusal) => return Err(refusal.into()),
            };
            match closed.code {
                Some(NORMAL) => return Ok(0),
                Some(KEY_ENDED_CLOSE_CODE) => {
                    let reason = without_controls(&closed.reason);
                    let text = format!("\r\nThe server has ended this connection: {reason}");
                    self.screen.say(&text).await?;
                    return Ok(1);
                }
                Some(NOT_ALLOWED) => {
                    self.screen.say(NOT_OPENED).await?;
                    return Ok(1);
                }
                _ => {}
            }
            lost = if began.elapsed() >= self.pace.steady {
                1
            } else {
                lost + 1
            };
            if lost > MAX_RECONNECTS {
                return Err(Refusal::NoAnswer.into());
            }
            let code = closed.code;
            let log = get_logger(Some(LOGGER));
            log.info(&format!("gateway_reconnect code={code:?} attempt={lost}"));
            self.screen.say(&format!("\r\n{LOST}")).await?;
            self.keyboard.idle(self.pace.reconnect_delay).await?;
        }
    }

    /// Passes everything both ways until either side ends it.
    async fn relay(&mut self, socket: D::Socket) -> Result<Closed, End> {
        let (mut sink, mut stream) = socket.split();
        let silence = self.pace.ping_every * 2;
        let ended = tokio::select! {
            closed = show::<D, W>(&mut self.screen, &mut stream, silence) => closed,
            end = send::<D, R>(&mut self.keyboard, &mut sink, self.pace.ping_every) => Err(end),
        };
        let farewell = async {
            let _ = sink.close().await;
            // Reading on is what finishes the close.
            while let Some(Ok(_)) = stream.next().await {}
        };
        let _ = tokio::time::timeout(CLOSE_GRACE, farewell).await;
        ended
    }
}

/// How the server closed, as far as it said so.
#[derive(Debug, Default, PartialEq, Eq)]
struct Closed {
    code: Option<u16>,
    reason: String,
}

/// Shows what the server sends, until it closes or has been silent for too long.
async fn show<D: Doors, W: ClientWriter>(
    screen: &mut Screen<W>,
    stream: &mut SplitStream<D::Socket>,
    silence: Duration,
) -> Result<Closed, End> {
    let mut decoder = Decoder::new(DecoderOptions::default());
    while let Ok(Some(Ok(message))) = tokio::time::timeout(silence, stream.next()).await {
        match message {
            Message::Text(text) => {
                // What cannot be read any more is begun anew.
                let Ok(chunks) = decoder.feed(text.as_str()) else {
                    break;
                };
                for chunk in chunks {
                    screen.paint(&chunk).await?;
                }
            }
            Message::Close(Some(frame)) => {
                return Ok(Closed {
                    code: Some(frame.code.into()),
                    reason: frame.reason.to_string(),
                });
            }
            _ => {}
        }
    }
    Ok(Closed::default())
}

/// Sends what is typed, and asks for a sign of life now and then. Ends only
/// when the visitor does.
async fn send<D: Doors, R: ClientReader>(
    keyboard: &mut Keyboard<R>,
    sink: &mut SplitSink<D::Socket, Message>,
    ping_every: Duration,
) -> End {
    let mut ping = tokio::time::interval_at(Instant::now() + ping_every, ping_every);
    loop {
        let messages = tokio::select! {
            typed = keyboard.text() => match typed {
                Ok(text) => pieces(&text),
                Err(end) => return end,
            },
            _ = ping.tick() => vec![Message::Ping(bytes::Bytes::new())],
        };
        for message in messages {
            if sink.send(message).await.is_err() {
                // What the server said before it closed is still to be shown.
                return std::future::pending().await;
            }
        }
    }
}

fn pieces(text: &str) -> Vec<Message> {
    let chars: Vec<char> = text.chars().collect();
    let pieces = chars.chunks(MAX_TYPED_CHARS);
    let pieces = pieces.map(|piece| piece.iter().collect::<String>());
    pieces
        .map(|piece| Message::text(encode_terminal_data(&piece)))
        .collect()
}

/// What the visitor types.
struct Keyboard<R> {
    reader: R,
    /// Typed, and not looked at yet.
    typed: VecDeque<u8>,
    decoder: Utf8Decoder,
}

impl<R: ClientReader> Keyboard<R> {
    async fn read(&mut self) -> Result<Vec<u8>, End> {
        self.reader.read().await.ok_or(End::Left)
    }

    /// The next key, but none that begins with an escape: an arrow or a function
    /// key says nothing here, and has digits in it.
    async fn key(&mut self) -> Result<u8, End> {
        loop {
            if let Some(key) = self.typed.pop_front() {
                return Ok(key);
            }
            let typed = self.read().await?;
            if !typed.contains(&ESCAPE) {
                self.typed = typed.into();
            }
        }
    }

    /// The next of it as text; a character that arrives in pieces is waited for.
    async fn text(&mut self) -> Result<String, End> {
        loop {
            let typed = if self.typed.is_empty() {
                self.read().await?
            } else {
                std::mem::take(&mut self.typed).into()
            };
            let text = self.decoder.decode(&typed);
            if !text.is_empty() {
                return Ok(text);
            }
        }
    }

    /// Waits, with no session to type into: what is typed goes nowhere, but
    /// Ctrl-C leaves.
    async fn idle(&mut self, time: Duration) -> Result<(), End> {
        self.typed.clear();
        self.decoder = Utf8Decoder::default();
        let deadline = Instant::now() + time;
        while let Ok(typed) = tokio::time::timeout_at(deadline, self.read()).await {
            if typed?.contains(&CTRL_C) {
                return Err(End::Left);
            }
        }
        Ok(())
    }
}

/// Makes terminal output of what the server sends, as the web page does.
struct Screen<W> {
    writer: W,
    rows: Arc<AtomicU32>,
    color_mode: ColorMode,
    painted: bool,
}

impl<W: ClientWriter> Screen<W> {
    /// Writes a line of the gateway's own.
    async fn say(&mut self, text: &str) -> Result<(), End> {
        self.write(&format!("{text}\r\n")).await
    }

    async fn write(&mut self, text: &str) -> Result<(), End> {
        if text.is_empty() {
            return Ok(());
        }
        let written = self.writer.write(text.as_bytes().to_vec()).await;
        written.map_err(|_| End::Left)
    }

    async fn paint(&mut self, chunk: &Chunk) -> Result<(), End> {
        let text = match chunk {
            Chunk::Data(text) => text.clone(),
            Chunk::Control(frame) => self.frame(frame),
            // A letter that no byte can say.
            Chunk::Garbled(frame) => self.frame(frame).replace(char::REPLACEMENT_CHARACTER, "?"),
        };
        let text = apply_color_mode(&text, self.color_mode).into_owned();
        self.write(&text).await
    }

    fn frame(&mut self, frame: &Map<String, Value>) -> String {
        let text = |name: &str| frame.get(name).and_then(Value::as_str).unwrap_or_default();
        let notice = match text("type") {
            "term" => return text("data").to_owned(),
            "snapshot" => return self.snapshot(text("screen"), frame.get("cursor")),
            "approval_pending" => "What you typed waits for an approval.".to_owned(),
            "worker_disconnected" => "The session is offline.".to_owned(),
            "error" => format!("Error: {}", without_controls(text("message"))),
            _ => return String::new(),
        };
        format!("\r\n[uterm] {notice}\r\n")
    }

    fn snapshot(&mut self, screen: &str, cursor: Option<&Value>) -> String {
        let mut rows = 0;
        if !std::mem::replace(&mut self.painted, true) {
            // What was written so far moves up out of sight instead of being
            // erased.
            rows = self.rows.load(Ordering::Relaxed).min(MAX_ROWS);
        }
        let mut cursor_at = String::new();
        // A screen with escape sequences puts the cursor where it belongs itself.
        if !screen.contains('\x1b') {
            let at = |name| Some(u128::from(cursor?.get(name)?.as_u64()?) + 1);
            if let (Some(x), Some(y)) = (at("x"), at("y")) {
                cursor_at = format!("\x1b[{y};{x}H");
            }
        }
        let scrolled = "\r\n".repeat(usize::try_from(rows).unwrap_or(0));
        let screen = screen.replace('\n', "\r\n");
        format!("{scrolled}{PREAMBLE}{screen}{cursor_at}")
    }
}

#[cfg(test)]
#[path = "visit_tests.rs"]
mod tests;
