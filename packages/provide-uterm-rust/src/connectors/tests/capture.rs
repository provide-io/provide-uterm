// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `capture_test.go`, `capture_restore_test.go` and the capture half of
//! `encoding_test.go`, over real sockets.

use std::path::{Path, PathBuf};

use proptest::prelude::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::super::capture::{capture, watch_scrollback, CaptureSession, Kept, Scrollback};
use super::super::capturetransport::Redraw;
use super::super::{build, CaptureState, CaptureTransport, MAX_REDRAW_BYTES, MAX_SCROLLBACK_ROWS};
use super::*;
use crate::emulator::{EmulatorOptions, Encoding, TerminalEmulator};
use crate::pty::{CaptureConnector, CHANNEL_GEOMETRY, CHANNEL_STDOUT};
use crate::termsession::{Options, TransportSession, WatchEvent};

/// A directory for sockets. Short, as a socket's path may be 104 bytes.
fn sockets() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("utcc")
        .tempdir_in("/tmp")
        .expect("tempdir")
}

fn frame(channel: u8, payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(payload.len()).expect("a length");
    [&[channel][..], &size.to_be_bytes(), payload].concat()
}

fn geometry(cols: u16, rows: u16) -> Vec<u8> {
    let payload = [cols.to_be_bytes(), rows.to_be_bytes()].concat();
    frame(CHANNEL_GEOMETRY, &payload)
}

/// Writes `frames` on one connection, which keeps their order.
async fn write(path: &Path, frames: &[Vec<u8>]) {
    let mut stream = UnixStream::connect(path).await.expect("connect");
    stream.write_all(&frames.concat()).await.expect("write");
}

async fn say(path: &Path, output: &str) {
    write(path, &[frame(CHANNEL_STDOUT, output.as_bytes())]).await;
}

struct Captured {
    connector: CaptureSession,
    socket: PathBuf,
    _dir: tempfile::TempDir,
}

fn captured(options: &Value) -> Captured {
    let dir = sockets();
    let socket = dir.path().join("c.sock");
    let mut options = config(options);
    options.insert("socket_path".into(), json!(socket));
    let connector = capture("pam-u-capture-1-2", "d", &options).expect("built");
    Captured {
        connector,
        socket,
        _dir: dir,
    }
}

impl Captured {
    async fn start(&self) {
        self.connector.start().await.expect("start");
    }

    async fn say(&self, output: &str) {
        say(&self.socket, output).await;
    }

    async fn resize(&self, cols: u16, rows: u16) {
        write(&self.socket, &[geometry(cols, rows)]).await;
        eventually("the resize", || {
            self.connector.snapshot().cols == u32::from(cols)
        })
        .await;
    }

    async fn shows(&self, text: &str) {
        shows(&self.connector, text).await;
    }

    async fn scrolled(&self, rows: &[&str]) {
        eventually("the rows scroll off", || {
            self.connector.scrollback() == rows
        })
        .await;
    }
}

fn first_row(connector: &dyn Connector) -> String {
    let screen = connector.snapshot().screen;
    screen.lines().next().expect("a row").trim_end().to_owned()
}

#[tokio::test]
async fn a_capture_is_a_connector_like_any_other() {
    let captured = captured(&json!({"input_mode": "hijack", "cols": 100, "rows": 30}));
    captured.start().await;
    assert!(captured.connector.is_connected() && captured.connector.session().is_some());
    captured.say("hello-capture\n").await;
    captured.shows("hello-capture").await;
    let snapshot = captured.connector.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (100, 30));
    let analysis = captured.connector.analysis();
    let upstream = format!("upstream: unix:{}", captured.socket.display());
    for want in [
        "[pty_capture session analysis",
        &upstream,
        "input_mode: hijack",
    ] {
        assert!(analysis.contains(want), "{want:?} in {analysis}");
    }
    assert_eq!(captured.connector.events().len(), 1);
    captured.connector.stop().await.expect("stop");
    assert!(!captured.connector.is_connected());
}

#[tokio::test]
async fn a_capture_can_be_paused_and_switched_and_only_watched() {
    let captured = captured(&json!({"input_mode": "hijack"}));
    captured.start().await;
    let connector = &captured.connector;
    assert!(connector.analysis().contains("paused: False"));
    connector.handle_control("pause");
    assert!(connector.analysis().contains("paused: True"));
    // Opening ends the pause.
    connector.set_mode("open").expect("a mode");
    let analysis = connector.analysis();
    assert!(analysis.contains("input_mode: open") && analysis.contains("paused: False"));
    assert!(matches!(
        connector.set_mode("shared"),
        Err(super::super::ConnectorError::InvalidMode(mode)) if mode == "shared"
    ));
    // It was given no keystroke socket, which makes it one to watch.
    connector.handle_input("ls\r").await.expect("dropped");
    connector.stop().await.expect("stop");
}

/// A program may claim a size the emulator has no room for; the screen stays.
#[tokio::test]
async fn an_impossible_size_is_ignored() {
    let captured = captured(&json!({"cols": 80, "rows": 24}));
    captured.start().await;
    write(
        &captured.socket,
        &[geometry(60_000, 24), frame(CHANNEL_STDOUT, b"still here")],
    )
    .await;
    captured.shows("still here").await;
    let snapshot = captured.connector.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (80, 24));
    captured.connector.stop().await.expect("stop");
}

#[test]
fn a_bad_capture_configuration_is_refused() {
    for (value, want) in [
        (json!({}), "socket_path"),
        (json!({"socket_path": "/x", "bogus": 1}), "bogus"),
        (json!({"socket_path": "/x", "input_mode": "no"}), "no"),
        (json!({"socket_path": "/x", "cols": 3000}), "3000x24"),
    ] {
        let Err(error) = build("s", "n", "pty_capture", &config(&value)) else {
            panic!("{value} was built");
        };
        assert!(error.to_string().contains(want), "{error}");
    }
    let value = config(&json!({"socket_path": "/tmp/x.sock"}));
    let connector = build("s", "n", "pty_capture", &value).expect("built");
    let state = connector.capture_state().expect("it keeps state");
    state.restore_screen("x", 0, 5).expect_err("no columns");
    state.restore_screen("x", 5, 3000).expect_err("too tall");
}

#[tokio::test]
async fn a_character_split_between_frames_is_joined() {
    let captured = captured(&json!({}));
    captured.start().await;
    let text = "中文 café ─";
    let (head, tail) = text.as_bytes().split_at(2);
    let frames = [frame(CHANNEL_STDOUT, head), frame(CHANNEL_STDOUT, tail)];
    write(&captured.socket, &frames).await;
    captured.shows(text).await;
    captured.connector.stop().await.expect("stop");
}

struct Transported {
    transport: CaptureTransport,
    socket: PathBuf,
    dir: tempfile::TempDir,
}

fn transported(stdin: Option<&str>) -> Transported {
    let dir = sockets();
    let socket = dir.path().join("c.sock");
    let mut options = config(&json!({"socket_path": socket}));
    if let Some(stdin) = stdin {
        options.insert("stdin_socket_path".into(), json!(dir.path().join(stdin)));
    }
    let capture = CaptureConnector::new("s", "n", options).expect("built");
    Transported {
        transport: CaptureTransport::new(Arc::new(capture)),
        socket,
        dir,
    }
}

async fn connect(transport: &CaptureTransport) {
    let options = ConnectOptions::default();
    transport.connect("", 0, &options).await.expect("connect");
}

#[tokio::test]
async fn output_is_received_in_the_pieces_asked_for() {
    let Transported {
        transport, socket, ..
    } = &transported(None);
    connect(transport).await;
    assert!(transport.is_connected());
    let brief = Duration::from_millis(30);
    assert_eq!(transport.receive(64, brief).await.expect("quiet"), b"");
    transport.receive(0, brief).await.expect_err("no size");
    say(socket, "abcdef").await;
    assert_eq!(transport.receive(4, SOON).await.expect("some"), b"abcd");
    let rest = transport.receive(4, Duration::ZERO).await;
    assert_eq!(rest.expect("the rest"), b"ef");
    // Connecting again binds it again.
    connect(transport).await;
    transport.disconnect().await.expect("disconnect");
    let error = transport.receive(64, SOON).await.expect_err("closed");
    assert!(matches!(error, TransportError::Closed(_)), "{error:?}");
}

#[tokio::test]
async fn input_goes_to_the_keystroke_socket() {
    let Transported { transport, dir, .. } = &transported(Some("in.sock"));
    let listener = UnixListener::bind(dir.path().join("in.sock")).expect("bind");
    connect(transport).await;
    let (sent, heard) = tokio::join!(transport.send(b"ls\r"), async {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut heard = [0; 3];
        stream.read_exact(&mut heard).await.expect("read");
        heard
    });
    sent.expect("send");
    assert_eq!(&heard, b"ls\r");
    transport.disconnect().await.expect("disconnect");
}

#[tokio::test]
async fn a_resize_waits_for_the_output_before_it() {
    let Transported {
        transport, socket, ..
    } = &transported(None);
    let told = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&told);
    transport.on_resize(Box::new(move |cols, rows, redraw| {
        lock(&sink).push((cols, rows, redraw.to_vec()));
    }));
    connect(transport).await;
    let output = "old\x1b[2Jnew";
    let frames = [frame(CHANNEL_STDOUT, output.as_bytes()), geometry(100, 40)];
    write(socket, &frames).await;
    let mut got = Vec::new();
    let reading = async {
        while lock(&told).is_empty() {
            let data = transport.receive(4, Duration::from_millis(20)).await;
            let data = data.expect("output");
            assert!(data.is_empty() || lock(&told).is_empty());
            got.extend(data);
        }
    };
    tokio::time::timeout(SOON, reading).await.expect("a resize");
    assert_eq!(got, output.as_bytes());
    assert_eq!(*lock(&told), [(100, 40, b"\x1b[2Jnew".to_vec())]);
    transport.disconnect().await.expect("disconnect");
}

#[test]
fn a_redraw_keeps_the_newest_output_up_to_its_bound() {
    let mut redraw = Redraw::default();
    redraw.note(b"\x1b[2Jhead");
    redraw.note(&vec![b'y'; MAX_REDRAW_BYTES]);
    assert_eq!(redraw.bytes(), vec![b'y'; MAX_REDRAW_BYTES]);
}

proptest! {
    /// A redraw starts at the last clear, however the output was cut. Go and
    /// the reference look for one within a single drain only.
    #[test]
    fn a_redraw_starts_at_the_last_clear(
        parts in proptest::collection::vec(
            prop_oneof![
                Just("\x1b[2J"), Just("\x1b[?1049h"), Just("\x1bc"),
                Just("\x1b[2"), Just("\x1b"), Just("J"), Just("c"), Just("text"),
            ],
            0..12,
        ),
        size in 1_usize..6,
    ) {
        let output = parts.concat();
        let mut redraw = Redraw::default();
        for piece in output.as_bytes().chunks(size) {
            redraw.note(piece);
        }
        let clears = ["\x1b[2J", "\x1b[?1049h", "\x1bc"];
        let last = clears.iter().filter_map(|clear| output.rfind(clear)).max();
        prop_assert_eq!(redraw.bytes(), &output.as_bytes()[last.unwrap_or(0)..]);
    }

    #[test]
    fn scrollback_is_the_tail(rows in proptest::collection::vec("[a-z]{0,3}", 0..20), bound in 0_usize..6) {
        let mut scrollback = Scrollback::new(bound);
        for row in &rows {
            scrollback.push(row);
        }
        prop_assert_eq!(scrollback.to_vec(), &rows[rows.len().saturating_sub(bound)..]);
    }
}

#[tokio::test]
async fn the_session_follows_the_terminals_size() {
    let captured = captured(&json!({"cols": 80, "rows": 24}));
    captured.start().await;
    let told = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&told);
    let session = captured.connector.session().expect("a session");
    session.add_watch(Box::new(move |event| {
        if let WatchEvent::Resized { cols, rows } = event {
            lock(&sink).push((cols, rows));
        }
    }));
    let wide = "x".repeat(90);
    captured.say(&format!("\x1b[2J\x1b[H{wide}")).await;
    captured.shows("xxxxxxxxxx\n").await;
    captured.resize(100, 40).await;
    assert_eq!(first_row(&captured.connector), wide);
    eventually("the watcher hears", || *lock(&told) == [(100, 40)]).await;

    // It comes back at the size it was last told.
    captured.connector.stop().await.expect("stop");
    captured.start().await;
    let snapshot = captured.connector.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (100, 40));
    captured.connector.stop().await.expect("stop");
}

#[tokio::test]
async fn no_scrollback_is_kept_until_asked_for() {
    let captured = captured(&json!({"cols": 10, "rows": 2}));
    captured.start().await;
    captured.say("a\nb\nc\nd").await;
    captured.shows("d").await;
    assert!(captured.connector.scrollback().is_empty());
    captured.connector.stop().await.expect("stop");
}

#[tokio::test]
async fn the_newest_scrollback_is_kept() {
    let captured = captured(&json!({"cols": 10, "rows": 2}));
    captured.connector.keep_scrollback(2, &[]);
    captured.start().await;
    captured.say("one\ntwo\nthree\nfour\nfive").await;
    captured.scrolled(&["two", "three"]).await;
    let kept = captured.connector.scrollback();
    captured.connector.keep_scrollback(1, &kept);
    assert_eq!(captured.connector.scrollback(), ["three"]);
    captured.connector.stop().await.expect("stop");
}

#[tokio::test]
async fn a_resize_scrolls_nothing_off_twice() {
    let captured = captured(&json!({"cols": 10, "rows": 2}));
    captured.connector.keep_scrollback(10, &[]);
    captured.start().await;
    captured.say("one\ntwo\nthree").await;
    captured.scrolled(&["one"]).await;
    captured.resize(12, 2).await;
    captured.say("\nfour").await;
    captured.shows("four").await;
    captured.scrolled(&["one", "two"]).await;
    captured.connector.stop().await.expect("stop");
}

#[tokio::test]
async fn clearing_empties_the_scrollback() {
    let captured = captured(&json!({"cols": 10, "rows": 1}));
    captured.connector.keep_scrollback(10, &[]);
    captured.start().await;
    captured.say("a\nb").await;
    captured.scrolled(&["a"]).await;
    captured.connector.clear();
    assert!(captured.connector.scrollback().is_empty());
    captured.connector.stop().await.expect("stop");
}

fn emulator(cols: u32, rows: u32) -> TerminalEmulator {
    TerminalEmulator::new(EmulatorOptions {
        cols,
        rows,
        encoding: Encoding::Utf8,
        ..EmulatorOptions::default()
    })
    .expect("a size")
}

#[tokio::test]
async fn a_restored_screen_goes_on_where_it_left_off() {
    let mut live = emulator(20, 4);
    live.process(b"\x1b[1;31mred\x1b[0m line\r\n\x1b[2;5Hmoved\x1b[?25l");
    let saved = live.ansi_screen();
    let captured = captured(&json!({}));
    let before = ["older".to_owned(), "old".to_owned()];
    captured.connector.keep_scrollback(10, &before);
    captured
        .connector
        .restore_screen(&saved, 20, 4)
        .expect("a size");
    captured.start().await;
    let session = captured.connector.session().expect("a session");
    assert_eq!(session.ansi_screen(), saved);
    assert_eq!(session.size(), (20, 4));
    assert_eq!(captured.connector.scrollback(), before);
    captured.say("!").await;
    live.process(b"!");
    let want = live.ansi_screen();
    eventually("the output after it", || session.ansi_screen() == want).await;
    captured.connector.stop().await.expect("stop");
}

#[tokio::test]
async fn a_restored_screen_survives_a_resize_and_is_painted_once() {
    let captured = captured(&json!({}));
    let kept = "kept on screen";
    captured
        .connector
        .restore_screen(kept, 20, 3)
        .expect("a size");
    captured.start().await;
    captured.resize(30, 3).await;
    assert_eq!(first_row(&captured.connector), kept);
    captured.connector.stop().await.expect("stop");
    captured.start().await;
    assert!(!captured.connector.snapshot().screen.contains(kept));
    captured.connector.stop().await.expect("stop");
}

#[tokio::test]
async fn rows_scrolled_off_a_restored_screen_join_its_scrollback() {
    let captured = captured(&json!({}));
    captured
        .connector
        .keep_scrollback(10, &["earlier".to_owned()]);
    captured
        .connector
        .restore_screen("top\nmiddle\nbottom", 10, 3)
        .expect("a size");
    captured.start().await;
    captured.say("\nnext").await;
    captured.scrolled(&["earlier", "top"]).await;
    captured.connector.stop().await.expect("stop");
}

#[test]
fn scrollback_is_bounded_whatever_is_asked_for() {
    let mut scrollback = Scrollback::new(usize::MAX);
    for _ in 0..=MAX_SCROLLBACK_ROWS {
        scrollback.push("");
    }
    assert_eq!(scrollback.to_vec().len(), MAX_SCROLLBACK_ROWS);
}

#[test]
fn no_row_is_rendered_only_to_be_dropped() {
    let connect = Box::new(|| Box::pin(async { Ok(()) }) as _);
    let options = Options {
        cols: 10,
        rows: 1,
        ..Options::default()
    };
    let session =
        TransportSession::new(Arc::new(Arc::<Fake>::default()), connect, options).expect("a size");
    let stray = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&stray);
    let keep = Box::new(move |row: &str| lock(&sink).push(row.to_owned()));
    session.with_emulator(|emulator| emulator.set_scrollback_sink(Some(keep)));
    let kept = Arc::new(Mutex::new(Kept::default()));
    watch_scrollback(&session, &kept);
    session.with_emulator(|emulator| emulator.process(b"a\r\nb"));
    assert!(lock(&stray).is_empty());
    lock(&kept).scrollback = Scrollback::new(5);
    watch_scrollback(&session, &kept);
    session.with_emulator(|emulator| emulator.process(b"\r\nc"));
    assert_eq!(lock(&kept).scrollback.to_vec(), ["b"]);
}

#[tokio::test]
async fn a_changed_configuration_is_taken_while_it_runs() {
    let captured = captured(&json!({"cols": 80, "rows": 24}));
    captured.start().await;
    let wide = "x".repeat(90);
    captured.say(&wide).await;
    captured.shows("xxxxxxxxxx\n").await;
    let change = |more: Value| {
        let mut changed = config(&json!({"socket_path": captured.socket}));
        changed.extend(config(&more));
        captured.connector.reconfigure(&changed)
    };
    assert!(change(json!({"cols": 100, "rows": 40})).expect("fine"));
    captured.shows(&wide).await;
    let snapshot = captured.connector.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (100, 40));
    for refused in [json!({"cols": 5000}), json!({"cols": 90, "bogus": 1})] {
        change(refused).expect_err("no such terminal");
    }
    assert!(!change(json!({"socket_path": "/run/other.sock"})).expect("fine"));
    assert_eq!(captured.connector.snapshot().cols, 100);
    captured.connector.stop().await.expect("stop");

    let telnet = json!({"host": "127.0.0.1", "port": 1});
    let telnet = super::super::build("s", "s", "telnet", &config(&telnet)).expect("built");
    let same = config(&json!({"host": "127.0.0.1", "port": 1}));
    assert!(!telnet.reconfigure(&same).expect("fine"));
}
