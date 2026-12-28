// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's `tests/gateway/test_ssh_visit.py`, on a clock that jumps.

use std::io;
use std::sync::{Mutex, PoisonError};

use serde_json::json;
use tokio::io::DuplexStream;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::WebSocketStream;

use super::*;
use crate::controlchannel::encode_control_frame;
use crate::gateway::server_client::OpenSession;

const GREETING: &str = "Signed in as alice (operator)\r\n";
const LIST: &str = "The sessions you may open:\r\n   1  Build machine  (build)\r\n   2  logs\r\n";
const ASKED: &str = "Number, or q to leave: ";
const PAINTED: &str = "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[H";

type Shared<T> = Arc<Mutex<T>>;

fn lock<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn person(subject: &str, role: &str, sessions: &[(&str, &str)]) -> Person {
    let sessions = sessions.iter().map(|(id, name)| OpenSession {
        id: (*id).to_owned(),
        name: (*name).to_owned(),
    });
    Person {
        subject: subject.to_owned(),
        role: role.to_owned(),
        sessions: sessions.collect(),
    }
}

fn alice() -> Person {
    let sessions = [("build", "Build machine"), ("logs", "logs")];
    person("alice", "operator", &sessions)
}

/// What one connection says, and how it ends once it has heard `hears`.
#[derive(Clone, Default)]
struct Said {
    messages: Vec<String>,
    hears: String,
    /// `None` just goes away.
    close: Option<(u16, &'static str)>,
    /// Goes on for ever instead of ending.
    stays: bool,
}

fn says(messages: &[&str]) -> Said {
    Said {
        messages: messages.iter().map(|text| (*text).to_owned()).collect(),
        close: Some((1000, "")),
        ..Said::default()
    }
}

impl Said {
    fn hears(mut self, text: &str) -> Self {
        text.clone_into(&mut self.hears);
        self
    }

    fn closes(mut self, code: u16, reason: &'static str) -> Self {
        self.close = Some((code, reason));
        self
    }

    fn goes(mut self) -> Self {
        self.close = None;
        self
    }

    async fn play(self, mut socket: WebSocketStream<DuplexStream>, heard: Shared<Vec<String>>) {
        for message in self.messages {
            let _ = socket.send(Message::text(message)).await;
        }
        let mut all = String::new();
        while self.stays || !all.contains(&self.hears) {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    all.push_str(text.as_str());
                    lock(&heard).push(text.to_string());
                }
                Some(Ok(Message::Ping(_))) => {
                    let _ = socket.flush().await;
                }
                Some(Ok(_)) => {}
                _ => return,
            }
        }
        if let Some((code, reason)) = self.close {
            let frame = CloseFrame {
                code: code.into(),
                reason: reason.into(),
            };
            let _ = socket.close(Some(frame)).await;
            while let Some(Ok(_)) = socket.next().await {}
        }
    }
}

/// Opens each connection in turn.
struct Server {
    person: Result<Person, Refusal>,
    sockets: Mutex<VecDeque<Result<Said, Refusal>>>,
    opened: Mutex<Vec<String>>,
    heard: Shared<Vec<String>>,
}

impl Server {
    fn new(sockets: impl IntoIterator<Item = Result<Said, Refusal>>) -> Self {
        Self {
            person: Ok(alice()),
            sockets: Mutex::new(sockets.into_iter().collect()),
            opened: Mutex::default(),
            heard: Arc::default(),
        }
    }

    fn of(person: Result<Person, Refusal>) -> Self {
        Self {
            person,
            ..Self::new([])
        }
    }

    fn heard(&self) -> String {
        lock(&self.heard).concat()
    }
}

fn visitor() -> Visitor {
    Visitor {
        fingerprint: format!("SHA256:{}", "A".repeat(43)),
        address: "192.0.2.7".to_owned(),
    }
}

impl Doors for Server {
    type Socket = WebSocketStream<DuplexStream>;

    fn person(&self, by: &Visitor) -> impl std::future::Future<Output = Result<Person, Refusal>> {
        assert_eq!(*by, visitor());
        std::future::ready(self.person.clone())
    }

    async fn open(&self, by: &Visitor, session_id: &str) -> Result<Self::Socket, Refusal> {
        assert_eq!(*by, visitor());
        lock(&self.opened).push(session_id.to_owned());
        let said = lock(&self.sockets).pop_front().unwrap()?;
        let (near, far) = tokio::io::duplex(1024 * 1024);
        let far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
        tokio::spawn(said.play(far, Arc::clone(&self.heard)));
        Ok(WebSocketStream::from_raw_socket(near, Role::Client, None).await)
    }
}

/// Types each piece after so many seconds, and then goes or stays.
struct Typist {
    pieces: VecDeque<(Instant, Vec<u8>)>,
    stays: bool,
}

impl ClientReader for Typist {
    async fn read(&mut self) -> Option<Vec<u8>> {
        if let Some((at, _)) = self.pieces.front() {
            tokio::time::sleep_until(*at).await;
        } else if self.stays {
            std::future::pending::<()>().await;
        }
        Some(self.pieces.pop_front()?.1)
    }
}

/// Shows what is written, until it breaks.
#[derive(Clone, Default)]
struct Shown {
    data: Shared<Vec<u8>>,
    breaks_at: Option<&'static str>,
}

impl ClientWriter for Shown {
    fn write(&mut self, data: Vec<u8>) -> impl std::future::Future<Output = io::Result<()>> {
        if self.breaks_at.is_some_and(|text| data == text.as_bytes()) {
            return std::future::ready(Err(io::Error::other("broken")));
        }
        lock(&self.data).extend(data);
        std::future::ready(Ok(()))
    }
}

/// How a visit went.
struct Went {
    status: u32,
    text: String,
    opened: Vec<String>,
}

struct Guest<'a> {
    wanted: &'a str,
    typed: Vec<(u64, &'a [u8])>,
    stays: bool,
    color_mode: ColorMode,
    rows: u32,
    shown: Shown,
}

impl<'a> Guest<'a> {
    /// Types these, one after the other, and stays.
    fn typing(typed: &[&'a [u8]]) -> Self {
        Self {
            wanted: "build",
            typed: typed.iter().map(|piece| (0, *piece)).collect(),
            stays: true,
            color_mode: ColorMode::Passthrough,
            rows: 3,
            shown: Shown::default(),
        }
    }

    fn wanting(mut self, wanted: &'a str) -> Self {
        self.wanted = wanted;
        self
    }

    fn goes(mut self) -> Self {
        self.stays = false;
        self
    }

    async fn at(self, server: &Server) -> Went {
        let now = Instant::now();
        let pieces = self.typed.iter().map(|(after, piece)| {
            let at = now + Duration::from_secs(*after);
            (at, piece.to_vec())
        });
        let terminal = Terminal {
            reader: Typist {
                pieces: pieces.collect(),
                stays: self.stays,
            },
            writer: self.shown.clone(),
            rows: Arc::new(AtomicU32::new(self.rows)),
            color_mode: self.color_mode,
        };
        let pace = Pace::default();
        let by = visitor();
        let visit = visit(server, &by, self.wanted, terminal, pace);
        let day = Duration::from_secs(86_400);
        let status = tokio::time::timeout(day, visit).await.unwrap();
        let text = String::from_utf8(lock(&self.shown.data).clone()).unwrap();
        let opened = lock(&server.opened).clone();
        Went {
            status,
            text,
            opened,
        }
    }
}

// --- who, and what they may open ---

#[tokio::test(start_paused = true)]
async fn who_opens_nothing_is_told_so() {
    let nothing = |subject, role| Ok(person(subject, role, &[]));
    for (answer, said) in [
        (Err(Refusal::NoAnswer), CANNOT_ASK.to_owned()),
        (Err(Refusal::NoSshLogin), NO_SSH_LOGIN.to_owned()),
        (Err(Refusal::NotLetIn), NOT_LET_IN.to_owned()),
        (
            nothing("alice", "operator"),
            format!("{GREETING}{NO_SESSIONS}"),
        ),
        (
            nothing("al\x1b[31mice\u{202e}", "op\x07erator"),
            format!("Signed in as al[31mice (operator)\r\n{NO_SESSIONS}"),
        ),
    ] {
        let went = Guest::typing(&[]).at(&Server::of(answer)).await;
        assert_eq!((went.status, went.text), (1, format!("{said}\r\n")));
    }
}

#[tokio::test(start_paused = true)]
async fn the_user_name_opens_its_session_at_once() {
    let server = Server::new([Ok(says(&[]))]);
    let went = Guest::typing(&[]).wanting("logs").at(&server).await;
    assert_eq!((went.status, went.text.as_str()), (0, GREETING));
    assert_eq!(went.opened, ["logs"]);
}

/// The same for a session that is not there and for one they may not open.
#[tokio::test(start_paused = true)]
async fn any_other_user_name_shows_the_sessions() {
    for wanted in ["alice", "secret", "", "BUILD", "Build machine"] {
        let server = Server::new([Ok(says(&[]))]);
        let went = Guest::typing(&[b"2\r"]).wanting(wanted).at(&server).await;
        assert_eq!(went.text, format!("{GREETING}{LIST}{ASKED}2\r\n"));
        assert_eq!((went.status, went.opened), (0, vec!["logs".to_owned()]));
    }
}

#[tokio::test(start_paused = true)]
async fn a_name_acts_on_no_terminal() {
    let sessions = [("a", "evil\x1b[2J\r\n9  fake"), ("\u{202e}b", "b")];
    let server = Server::of(Ok(person("alice", "viewer", &sessions)));
    let went = Guest::typing(&[b"q\r"]).wanting("").at(&server).await;
    let listed = "\r\n   1  evil[2J9  fake  (a)\r\n   2  b\r\nNumber";
    assert!(went.text.contains(listed), "{:?}", went.text);
}

/// What is typed piece by piece, what is shown of it, and what is opened.
type Choice<'a> = (&'a [&'a [u8]], String, &'a [&'a str]);

#[tokio::test(start_paused = true)]
async fn how_a_session_is_chosen() {
    let again = |first: &str, then: &str| format!("{first}\r\n{ASKED}{then}\r\n");
    let plain = str::to_owned;
    let rows: [Choice<'_>; 17] = [
        (&[b"1\r"], plain("1\r\n"), &["build"]),
        (&[b"1\n"], plain("1\r\n"), &["build"]),
        (&[b"1", b"\r\n"], plain("1\r\n"), &["build"]),
        (&[b"3\r", b"2\r"], again("3", "2"), &["logs"]),
        (&[b"0\r2\r"], again("0", "2"), &["logs"]),
        (&[b"\r2\r"], again("", "2"), &["logs"]),
        (&[b"x-/:1y\r"], plain("1\r\n"), &["build"]),
        (
            &[b"\x7f12\x7f\x08\x082\r"],
            plain("12\x08 \x08\x08 \x082\r\n"),
            &["logs"],
        ),
        // An arrow or a function key has digits in it.
        (
            &[b"\x1b[3~", b"\x1b[1;5C", b"2\r"],
            plain("2\r\n"),
            &["logs"],
        ),
        (&[b"12345678\r", b"1\r"], again("123456", "1"), &["build"]),
        (&[b"q\r"], plain("q\r\n"), &[]),
        (&[b"q1q\r"], plain("q\r\n"), &[]),
        (&[b"q\x7f1q\r"], plain("q\x08 \x081\r\n"), &["build"]),
        (&[b"1\x03"], plain("1\r\n"), &[]),
        (&[b"\x04"], plain("\r\n"), &[]),
        (&[b"1"], plain("1"), &[]),
        (&[], String::new(), &[]),
    ];
    for (typed, echo, opened) in rows {
        let server = Server::new([Ok(says(&[]))]);
        let went = Guest::typing(typed).goes().wanting("").at(&server).await;
        assert_eq!(went.text, format!("{GREETING}{LIST}{ASKED}{echo}"));
        assert_eq!((went.status, went.opened == opened), (0, true), "{typed:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn who_does_not_choose_is_not_waited_for() {
    let began = Instant::now();
    let went = Guest::typing(&[b"1"])
        .wanting("")
        .at(&Server::new([]))
        .await;
    assert!(went.text.ends_with(&format!("{ASKED}1\r\n")));
    assert_eq!((went.status, began.elapsed()), (0, CHOICE_TIMEOUT));
}

#[tokio::test(start_paused = true)]
async fn what_is_typed_after_the_choice_goes_to_the_session() {
    for (typed, rest) in [
        (&b"1\rls\r"[..], "ls\r"),
        (b"1\r\nls\n", "ls\n"),
        (b"1\nls\n", "ls\n"),
    ] {
        let server = Server::new([Ok(says(&[]).hears(rest))]);
        let went = Guest::typing(&[typed]).wanting("").at(&server).await;
        assert_eq!((went.status, server.heard().as_str()), (0, rest));
    }
}

// --- the session ---

#[tokio::test(start_paused = true)]
async fn text_goes_both_ways_as_utf_8() {
    let typed = "é€😀".as_bytes();
    let escaped = encode_terminal_data("\x10\x02 😀");
    let server = Server::new([Ok(says(&["grüße ", &escaped]).hears("é€😀"))]);
    let pieces = [&typed[..1], &typed[1..4], &typed[4..7], &typed[7..]];
    let went = Guest::typing(&pieces).at(&server).await;
    assert_eq!(went.text, format!("{GREETING}grüße \x10\x02 😀"));
    assert_eq!((went.status, server.heard().as_str()), (0, "é€😀"));
}

#[tokio::test(start_paused = true)]
async fn a_paste_is_sent_in_pieces_and_a_control_character_is_no_frame() {
    let text = format!("\x10\x02{}b", "ä".repeat(5000));
    let server = Server::new([Ok(says(&[]).hears(&format!("{}b", "ä".repeat(900))))]);
    let went = Guest::typing(&[text.as_bytes()]).at(&server).await;
    assert_eq!(went.status, 0);
    let first: String = text.chars().take(MAX_TYPED_CHARS).collect();
    let rest: String = text.chars().skip(MAX_TYPED_CHARS).collect();
    let sent = [encode_terminal_data(&first), encode_terminal_data(&rest)];
    assert_eq!(*lock(&server.heard), sent);
}

#[tokio::test(start_paused = true)]
async fn what_is_shown_of_a_frame() {
    let cursor = |cursor: Value| json!({"type": "snapshot", "screen": "a", "cursor": cursor});
    let plain = format!("{PAINTED}a");
    let mut rows = vec![
        (json!({"type": "term", "data": "x"}), "x".to_owned()),
        (json!({"type": "term", "data": 5}), String::new()),
        (json!({"type": "term"}), String::new()),
        (json!({"type": "hello", "role": "operator"}), String::new()),
        (
            json!({"type": "redirect", "path": "/ws/browser/other/term"}),
            String::new(),
        ),
        (
            json!({"type": "approval_pending", "command": "rm"}),
            "\r\n[uterm] What you typed waits for an approval.\r\n".to_owned(),
        ),
        (
            json!({"type": "worker_disconnected"}),
            "\r\n[uterm] The session is offline.\r\n".to_owned(),
        ),
        (
            json!({"type": "error", "message": "rate_\x1b[2Jlimited"}),
            "\r\n[uterm] Error: rate_[2Jlimited\r\n".to_owned(),
        ),
        (
            json!({"type": "error"}),
            "\r\n[uterm] Error: \r\n".to_owned(),
        ),
        // What was written before moves up, instead of being erased.
        (
            json!({"type": "snapshot", "screen": "a\nb"}),
            format!("{PAINTED}a\r\nb"),
        ),
        (json!({"type": "snapshot"}), PAINTED.to_owned()),
        (cursor(json!({"x": 4, "y": 0})), format!("{plain}\x1b[1;5H")),
        (cursor(json!({"x": 0, "y": 2})), format!("{plain}\x1b[3;1H")),
        (
            json!({"type": "snapshot", "screen": "\x1b[1ma", "cursor": {"x": 4, "y": 0}}),
            format!("{PAINTED}\x1b[1ma"),
        ),
    ];
    let none = json!([
        null, [1, 2], {"x": 1}, {"y": 1}, {"x": -1, "y": 0}, {"x": 0, "y": -1}, {"x": true, "y": 1},
        {"x": 1.0, "y": 1},
    ]);
    for no_cursor in none.as_array().unwrap() {
        rows.push((cursor(no_cursor.clone()), plain.clone()));
    }
    for (frame, shown) in rows {
        let message = encode_control_frame(frame.as_object().unwrap());
        let server = Server::new([Ok(says(&[&message]))]);
        let went = Guest::typing(&[]).at(&server).await;
        assert_eq!(went.text, format!("{GREETING}{shown}"), "{frame}");
        assert_eq!(went.status, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn only_the_first_screen_moves_up_what_was_there() {
    let frame = json!({"type": "snapshot", "screen": "a"});
    let frame = encode_control_frame(frame.as_object().unwrap());
    let server = Server::new([
        Ok(says(&[&frame, &frame]).closes(1012, "")),
        Ok(says(&[&frame])),
    ]);
    let went = Guest::typing(&[]).at(&server).await;
    let again = format!("{PREAMBLE}a");
    assert_eq!(
        went.text,
        format!("{GREETING}{PAINTED}a{again}\r\n{LOST}\r\n{again}")
    );
}

/// The width of a terminal is nothing that this gateway goes by.
#[tokio::test(start_paused = true)]
async fn terminals_golden() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/gatewaylogin_golden.json"
    );
    let corpus = std::fs::read_to_string(path).unwrap();
    let corpus: Value = serde_json::from_str(&corpus).unwrap();
    let frame = json!({"type": "snapshot", "screen": "a"});
    let frame = encode_control_frame(frame.as_object().unwrap());
    let rows = corpus["terminals"].as_array().unwrap();
    assert_eq!(rows.len(), 12);
    for row in rows {
        let server = Server::new([Ok(says(&[&frame]))]);
        let mut guest = Guest::typing(&[]);
        guest.rows = row["rows"].as_u64().unwrap().try_into().unwrap();
        let went = guest.at(&server).await;
        let shown = went.text.strip_prefix(GREETING).unwrap();
        assert_eq!(shown.matches("\r\n").count(), row["scrolled"], "{row}");
    }
}

#[tokio::test(start_paused = true)]
async fn colours_that_the_terminal_has_not_are_changed() {
    let server = Server::new([Ok(says(&["\x1b[38;2;255;0;0mx"]))]);
    let mut guest = Guest::typing(&[]);
    guest.color_mode = ColorMode::Mode256;
    let went = guest.at(&server).await;
    assert_eq!(went.text, format!("{GREETING}\x1b[38;5;196mx"));
}

#[tokio::test(start_paused = true)]
async fn a_letter_that_has_no_bytes_ends_nothing() {
    let frame = r#"{"type":"term","data":"a\ud800b"}"#;
    let frame = format!("\x10\x02{:08x}:{frame}", frame.len());
    let server = Server::new([Ok(says(&[&frame]))]);
    let went = Guest::typing(&[]).at(&server).await;
    assert_eq!(went.text, format!("{GREETING}a?b"));
}

#[tokio::test(start_paused = true)]
async fn who_goes_leaves_the_session() {
    let server = Server::new([Ok(says(&[]).hears("more"))]);
    let went = Guest::typing(&[b"x"]).goes().at(&server).await;
    assert_eq!(went.status, 0);
    // As does somebody whose terminal takes nothing any more.
    let server = Server::new([Ok(says(&["boom"]).hears("never"))]);
    let mut guest = Guest::typing(&[]);
    guest.shown.breaks_at = Some("boom");
    assert_eq!(guest.at(&server).await.status, 0);
}

// --- when the connection ends ---

#[tokio::test(start_paused = true)]
async fn a_removed_key_ends_it_with_the_reason_and_for_good() {
    let server = Server::new([Ok(says(&[]).closes(4403, "this SSH key\x1b was removed"))]);
    let went = Guest::typing(&[]).at(&server).await;
    let said = "\r\nThe server has ended this connection: this SSH key was removed\r\n";
    assert_eq!((went.status, went.text), (1, format!("{GREETING}{said}")));
}

#[tokio::test(start_paused = true)]
async fn a_session_that_is_closed_to_them_is_not_tried_again() {
    for refused in [
        Err(Refusal::NotOpened),
        // What a full server says.
        Ok(says(&[]).closes(1008, "too many connections")),
    ] {
        let server = Server::new([refused]);
        let went = Guest::typing(&[]).at(&server).await;
        let text = format!("{GREETING}{NOT_OPENED}\r\n");
        assert_eq!((went.status, went.text), (1, text));
        assert_eq!(went.opened.len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_is_made_again() {
    let silent = Said {
        stays: true,
        ..Said::default()
    };
    for (lost, after) in [
        (Ok(says(&[]).closes(1012, "")), 3),
        (Ok(says(&[]).closes(1001, "")), 3),
        (Ok(says(&[]).goes()), 3),
        (Err(Refusal::NoAnswer), 3),
        // A stream that cannot be read is begun anew.
        (Ok(says(&["\x10\x02zzzzzzzz:{}"]).hears("never")), 3),
        // One that is only silent is not: it answers.
        (Ok(silent), 0),
    ] {
        let began = Instant::now();
        let server = Server::new([lost, Ok(says(&["back"]))]);
        if after == 0 {
            let mut guest = Guest::typing(&[]).goes();
            guest.typed = vec![(3600, b"x")];
            let went = guest.at(&server).await;
            assert_eq!((went.status, went.text.as_str()), (0, GREETING));
            continue;
        }
        let went = Guest::typing(&[]).at(&server).await;
        assert_eq!(went.text, format!("{GREETING}\r\n{LOST}\r\nback"));
        assert_eq!((went.status, went.opened), (0, vec!["build".to_owned(); 2]));
        let took = began.elapsed().as_secs();
        assert!((after..after + 2).contains(&took), "{took}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_that_gives_no_sign_of_life_is_lost() {
    let (near, far) = tokio::io::duplex(1024);
    let socket = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
    let (_sink, mut stream) = socket.split();
    let mut screen = Screen {
        writer: Shown::default(),
        rows: Arc::default(),
        color_mode: ColorMode::Passthrough,
        painted: false,
    };
    let began = Instant::now();
    let closed = show::<Server, _>(&mut screen, &mut stream, PING_EVERY * 2).await;
    assert_eq!(closed, Ok(Closed::default()));
    assert_eq!(began.elapsed(), PING_EVERY * 2);
    drop(far);
}

#[tokio::test(start_paused = true)]
async fn what_is_typed_into_nothing_goes_nowhere() {
    let server = Server::new([Err(Refusal::NoAnswer), Ok(says(&[]).hears("y"))]);
    let mut guest = Guest::typing(&[b"1\rls", b"\xc3", b"rm -rf /\r"]).wanting("");
    guest.typed.push((5, b"y"));
    // The rest of the choice, half a character and a command, before there is a
    // session again.
    let went = guest.at(&server).await;
    assert_eq!((went.status, server.heard().as_str()), (0, "y"));
}

#[tokio::test(start_paused = true)]
async fn who_waits_for_the_server_can_leave() {
    let typed: [&[&[u8]]; 2] = [&[b"x\x03"], &[]];
    for typed in typed {
        let server = Server::new([Err(Refusal::NoAnswer)]);
        let went = Guest::typing(typed).goes().at(&server).await;
        assert_eq!((went.status, went.opened.len()), (0, 1));
    }
}

#[tokio::test(start_paused = true)]
async fn a_key_that_is_refused_later_ends_it() {
    let server = Server::new([Ok(says(&[]).closes(1012, "")), Err(Refusal::NotLetIn)]);
    let went = Guest::typing(&[]).at(&server).await;
    let text = format!("{GREETING}\r\n{LOST}\r\n{NOT_LET_IN}\r\n");
    assert_eq!((went.status, went.text), (1, text));
}

#[tokio::test(start_paused = true)]
async fn it_is_given_up_after_twelve_attempts() {
    let refused = || (0..13).map(|_| Err(Refusal::NoAnswer));
    let went = Guest::typing(&[]).at(&Server::new(refused())).await;
    let lost = format!("\r\n{LOST}\r\n").repeat(12);
    let text = format!("{GREETING}{lost}{CANNOT_ASK}\r\n");
    assert_eq!((went.status, went.text), (1, text));
    // A connection that lasted a minute begins the count anew.
    for (seconds, status) in [(59, 1), (60, 0)] {
        let lasted = says(&[]).hears("x").closes(1012, "");
        let sockets = refused().take(12).chain([Ok(lasted)]);
        let server = Server::new(sockets.chain(refused().take(11)).chain([Ok(says(&[]))]));
        let mut guest = Guest::typing(&[]);
        guest.typed = vec![(12 * 3 + seconds, b"x")];
        assert_eq!(guest.at(&server).await.status, status, "{seconds}");
    }
}
