// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Go port's unit tests (`termsession_test.go`, `close_info_test.go`) over
//! a scripted transport, and the `CPython` corpora the TypeScript port keeps
//! for the session adapters.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::json;
use tokio::sync::Notify;

use super::*;
use crate::controlchannel::{encode_control_frame, DLE, STX};
use crate::screen::decode_cp437;
use crate::transports::{ConnectOptions, TextEncoding, TransportClosedError, TransportFuture};

const SOON: Duration = Duration::from_secs(10);
const BRIEFLY: Duration = Duration::from_millis(20);

type Received = Result<Vec<u8>, TransportError>;

/// Receives what is queued, then waits like a quiet peer.
#[derive(Default)]
struct Fake {
    queue: Mutex<VecDeque<Received>>,
    queued: Notify,
    sent: Mutex<Vec<Vec<u8>>>,
    refuses: AtomicBool,
    connects: Mutex<Vec<(String, u16, ConnectOptions)>>,
    disconnects: AtomicUsize,
}

impl Fake {
    fn queue(&self, received: Received) {
        lock(&self.queue).push_back(received);
        self.queued.notify_one();
    }

    fn say(&self, data: impl AsRef<[u8]>) {
        self.queue(Ok(data.as_ref().to_vec()));
    }
}

impl ConnectionTransport for Fake {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            if self.refuses.load(Ordering::SeqCst) {
                return Err(TransportError::Other("dial failed".into()));
            }
            lock(&self.connects).push((host.to_owned(), port, options.clone()));
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            if self.refuses.load(Ordering::SeqCst) {
                return Err(TransportError::NotConnected);
            }
            lock(&self.sent).push(data.to_vec());
            Ok(())
        })
    }

    fn receive(&self, _: usize, within: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            let next = async {
                loop {
                    if let Some(received) = lock(&self.queue).pop_front() {
                        return received;
                    }
                    self.queued.notified().await;
                }
            };
            timeout(within, next)
                .await
                .unwrap_or_else(|_| Ok(Vec::new()))
        })
    }

    fn is_connected(&self) -> bool {
        true
    }
}

fn over(fake: &Arc<Fake>, options: Options) -> TransportSession {
    let connect = ConnectOptions::default();
    sessions::dialing(fake.clone(), "host", 1, connect, options).expect("size")
}

async fn session(options: Options) -> (Arc<Fake>, TransportSession) {
    let fake = Arc::new(Fake::default());
    let session = over(&fake, options);
    session.connect().await.expect("connect");
    (fake, session)
}

fn with_frames() -> Options {
    Options {
        control_frames: true,
        ..Options::default()
    }
}

fn utf8() -> Options {
    Options {
        receive_encoding: Encoding::Utf8,
        ..Options::default()
    }
}

async fn until(session: &TransportSession, what: &str, done: impl Fn() -> bool) {
    let waiting = async {
        while !done() {
            session.wait_for_update(Duration::from_millis(5)).await;
        }
    };
    let waited = timeout(SOON, waiting).await;
    waited.unwrap_or_else(|_| panic!("never: {what}; screen {:?}", session.snapshot().screen));
}

async fn shows(session: &TransportSession, text: &str) {
    until(session, text, || session.snapshot().screen.contains(text)).await;
}

type Seen<T> = Arc<Mutex<Vec<T>>>;

fn watch_output(session: &TransportSession) -> Seen<Vec<u8>> {
    let seen = Seen::default();
    let sink = Arc::clone(&seen);
    session.add_watch(Box::new(move |event| {
        if let WatchEvent::Output { data, .. } = event {
            lock(&sink).push(data.to_vec());
        }
    }));
    seen
}

fn watch_frames(session: &TransportSession) -> Seen<Value> {
    let seen = Seen::default();
    let sink = Arc::clone(&seen);
    session.add_control_frame_watch(Box::new(move |payload| {
        lock(&sink).push(Value::Object(payload.clone()));
    }));
    seen
}

fn frame(payload: &Value) -> String {
    encode_control_frame(payload.as_object().expect("an object"))
}

fn going_away() -> TransportError {
    let mut close = TransportClose::new(CloseInitiator::Remote).with_reason("going away");
    close.code = Some(1001);
    TransportClosedError::new("connection closed", close).into()
}

#[tokio::test]
async fn output_reaches_the_screen_and_wakes_waiters() {
    let (fake, session) = session(Options {
        cols: 20,
        rows: 4,
        ..Options::default()
    })
    .await;
    assert_eq!(session.screen_change_seq(), 0);
    fake.say("hello prompt> ");
    shows(&session, "hello prompt>").await;
    let snapshot = session.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (20, 4));
    assert_eq!(session.size(), (20, 4));
    assert!(session.screen_change_seq() > 0 && session.is_connected());
    assert_eq!(session.update_seq(), session.screen_change_seq());
    assert!(session.ansi_screen().contains("hello prompt>"));
    assert!(!format!("{session:?}").contains("hello"));
}

#[tokio::test]
async fn watchers_see_raw_bytes_and_may_panic() {
    let (fake, session) = session(Options::default()).await;
    session.add_watch(Box::new(|_| panic!("boom")));
    let seen = watch_output(&session);
    fake.say("\x1b[31mred\x1b[0m");
    shows(&session, "red").await;
    assert_eq!(*lock(&seen), [b"\x1b[31mred\x1b[0m"]);
}

#[tokio::test]
async fn text_is_sent_in_the_chosen_encoding() {
    for (send_encoding, text, want) in [
        (SendEncoding::Cp437, "╔→", &b"\xc9?"[..]),
        (SendEncoding::Utf8, "é", "é".as_bytes()),
    ] {
        let (fake, session) = session(Options {
            send_encoding,
            ..Options::default()
        })
        .await;
        session.send(text).await.expect("send");
        assert_eq!(*lock(&fake.sent), [want]);
    }
}

#[tokio::test]
async fn a_send_can_fail() {
    let (fake, session) = session(Options::default()).await;
    let huge = "x".repeat(MAX_SEND_BYTES + 1);
    assert!(matches!(
        session.send(&huge).await,
        Err(TransportError::InvalidParameter { name: "data", .. })
    ));
    assert!(lock(&fake.sent).is_empty());
    fake.refuses.store(true, Ordering::SeqCst);
    assert!(matches!(
        session.send("x").await,
        Err(TransportError::NotConnected)
    ));
}

#[tokio::test]
async fn waiting_for_a_change() {
    let (fake, session) = session(Options::default()).await;
    assert!(!session.wait_for_update(BRIEFLY).await);
    assert!(!session.wait_for_screen_change(BRIEFLY, Some(0)).await);
    fake.say("x");
    assert!(session.wait_for_screen_change(SOON, Some(0)).await);
    // Already past it.
    assert!(
        session
            .wait_for_screen_change(Duration::ZERO, Some(0))
            .await
    );
    assert!(
        !session
            .wait_for_screen_change(Duration::ZERO, Some(1))
            .await
    );
    // Nothing new, however much came before.
    assert!(!session.wait_for_screen_change(BRIEFLY, None).await);
    let (changed, ()) = tokio::join!(session.wait_for_screen_change(SOON, None), async {
        fake.say("y");
    });
    assert!(changed);
    // One change short of enough.
    fake.say("z");
    assert!(!session.wait_for_screen_change(BRIEFLY, Some(3)).await);
    assert_eq!(session.screen_change_seq(), 3);
}

#[tokio::test]
async fn keys_are_answered() {
    let (fake, session) = session(Options::default()).await;
    let options = ExpectOptions {
        expect_text: Some("Command".into()),
        timeout: Some(SOON),
        ..ExpectOptions::default()
    };
    let (result, ()) = tokio::join!(session.send_expect("look", &options), async {
        while lock(&fake.sent).is_empty() {
            tokio::task::yield_now().await;
        }
        fake.say("Command [TL]: ");
    });
    assert!(result.expect("expect").matched());
    assert_eq!(*lock(&fake.sent), [b"look"]);
}

#[tokio::test]
async fn an_ended_connection_says_how() {
    for (error, want) in [
        (going_away(), "remote close 1001 going away"),
        (
            TransportError::Other("peer reset".into()),
            "unknown close (peer reset)",
        ),
    ] {
        let (fake, session) = session(Options::default()).await;
        assert_eq!(session.close_info(), None);
        fake.queue(Err(error));
        until(&session, "disconnected", || !session.is_connected()).await;
        assert_eq!(session.close_info().expect("a close").summary(), want);
        // Closing it as well changes nothing.
        session.close().await.expect("close");
        assert_eq!(session.close_info().expect("a close").summary(), want);
        assert_eq!(fake.disconnects.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn closing_is_a_local_close_until_the_next_connection() {
    let (fake, session) = session(Options::default()).await;
    session.close().await.expect("close");
    let close = session.close_info().expect("a close");
    assert_eq!(close.summary(), "local close (closed by client)");
    assert!(!session.is_connected());
    session.connect().await.expect("connect");
    assert_eq!(session.close_info(), None);
    fake.say("back");
    shows(&session, "back").await;
}

#[tokio::test]
async fn connecting_again_replaces_the_reader() {
    let (fake, session) = session(with_frames()).await;
    let frames = watch_frames(&session);
    // Half a frame, of which the next connection must know nothing.
    let ping = frame(&json!({"type": "ping"}));
    fake.say(&ping.as_bytes()[..5]);
    until(&session, "it is read", || lock(&fake.queue).is_empty()).await;
    session.connect().await.expect("connect");
    fake.say(format!("{ping}once"));
    shows(&session, "once").await;
    assert_eq!(session.screen_change_seq(), 1);
    assert_eq!(*lock(&frames), [json!({"type": "ping"})]);

    fake.refuses.store(true, Ordering::SeqCst);
    let error = session.connect().await.expect_err("refused");
    assert_eq!(error.to_string(), "dial failed");
    assert!(!session.is_connected());
    let close = session.close_info().expect("a close");
    assert_eq!(close.summary(), "local close (reconnecting)");
}

#[tokio::test]
async fn a_failed_connect_leaves_a_session_that_can_be_closed() {
    let fake = Arc::new(Fake::default());
    fake.refuses.store(true, Ordering::SeqCst);
    let session = over(&fake, Options::default());
    session.connect().await.expect_err("refused");
    assert!(!session.is_connected());
    session.close().await.expect("close");
}

#[tokio::test]
async fn dropping_a_session_ends_its_reader() {
    let (fake, session) = session(Options::default()).await;
    drop(session);
    let released = async {
        while Arc::strong_count(&fake) > 1 {
            tokio::task::yield_now().await;
        }
    };
    timeout(SOON, released).await.expect("the reader is gone");
}

#[tokio::test]
async fn frames_are_output_unless_asked_for() {
    let (fake, session) = session(Options::default()).await;
    let (output, frames) = (watch_output(&session), watch_frames(&session));
    let text = frame(&json!({"type": "render_speed", "cps": 2400})) + "hi";
    fake.say(&text);
    // The emulator, like the reference's, draws nothing after a DLE.
    until(&session, "it is read", || session.screen_change_seq() == 1).await;
    assert_eq!(*lock(&output), [text.as_bytes()]);
    assert!(lock(&frames).is_empty());
}

#[tokio::test]
async fn frames_are_taken_out_of_the_output() {
    let (fake, session) = session(with_frames()).await;
    let (output, frames) = (watch_output(&session), watch_frames(&session));
    session.add_control_frame_watch(Box::new(|_| panic!("boom")));
    let speed = json!({"type": "render_speed", "cps": 2400});
    fake.say(frame(&json!({"type": "ping"})));
    fake.say(frame(&speed) + "hi");
    fake.say("plain");
    shows(&session, "hiplain").await;
    assert_eq!(*lock(&frames), [json!({"type": "ping"}), speed]);
    // A read of frames alone is no output, and no screen change.
    assert_eq!(*lock(&output), [&b"hi"[..], b"plain"]);
    assert_eq!(session.screen_change_seq(), 2);
}

#[tokio::test]
async fn a_malformed_frame_costs_only_its_read() {
    let (fake, session) = session(with_frames()).await;
    fake.say(format!("{DLE}{STX}not-hex-len:{{}}"));
    fake.say("still alive");
    shows(&session, "still alive").await;
    assert!(session.is_connected());
}

#[tokio::test]
async fn session_reads_preserve_characters_through_disconnect() {
    let corpus = golden("sessionreads_golden.json");
    let rows = corpus.as_array().expect("session reads");
    assert_eq!(rows.len(), 5);
    for row in rows {
        let receive_encoding = match row["encoding"].as_str() {
            Some("utf-8") => Encoding::Utf8,
            Some("cp437") => Encoding::Cp437,
            _ => panic!("unknown encoding"),
        };
        for control_frames in [false, true] {
            let (fake, session) = session(Options {
                control_frames,
                receive_encoding,
                ..Options::default()
            })
            .await;
            let capture = session.capture_output(16);
            for read in row["reads"].as_array().expect("reads") {
                fake.say(hex::decode(read.as_str().expect("hex")).expect("valid bytes"));
            }
            fake.queue(Err(going_away()));
            until(&session, "disconnected", || !session.is_connected()).await;
            assert_eq!(capture.text(), row["text"], "{row} frames={control_frames}");
        }
    }
}

#[tokio::test]
async fn local_close_finishes_the_last_partial_character_once() {
    for control_frames in [false, true] {
        let (fake, session) = session(Options {
            control_frames,
            ..utf8()
        })
        .await;
        let capture = session.capture_output(16);
        fake.say([b'A', 0xf0, 0x9f]);
        shows(&session, "A").await;
        session.close().await.expect("close");
        assert_eq!(capture.text(), "A�");
        assert!(session.snapshot().screen.contains("A�"));
    }
}

#[tokio::test]
async fn a_resize_redraws_and_tells_the_watchers() {
    let session = over(
        &Arc::new(Fake::default()),
        Options {
            rows: 24,
            ..Options::default()
        },
    );
    let told = Seen::default();
    let sink = Arc::clone(&told);
    session.add_watch(Box::new(move |event| {
        if let WatchEvent::Resized { cols, rows } = event {
            lock(&sink).push((cols, rows));
        }
    }));
    let redraw = format!("\x1b[2J\x1b[H{}", "x".repeat(90));
    session.with_emulator(|emulator| emulator.process(redraw.as_bytes()));
    session.resize(80, 24, b"x").expect("the same size");
    assert!(lock(&told).is_empty());
    session.resize(0, 24, b"x").expect_err("no columns");
    assert_eq!((session.size(), session.screen_change_seq()), ((80, 24), 0));

    session.resize(100, 40, redraw.as_bytes()).expect("resize");
    let snapshot = session.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (100, 40));
    let first = snapshot.screen.lines().next().expect("a line");
    assert_eq!(first.trim_end(), "x".repeat(90));
    assert_eq!(session.screen_change_seq(), 1);
    assert_eq!(*lock(&told), [(100, 40)]);
}

#[tokio::test]
async fn a_resize_keeps_the_receive_encoding() {
    let session = over(&Arc::new(Fake::default()), utf8());
    session.resize(12, 3, "中".as_bytes()).expect("resize");
    assert!(session.snapshot().screen.starts_with("中          \n"));
}

#[tokio::test]
async fn a_capture_lasts_as_long_as_it_is_held() {
    let (fake, session) = session(Options::default()).await;
    fake.say("before ");
    shows(&session, "before").await;
    let capture = session.capture_output(DEFAULT_CAPTURE_CHARS);
    let short = session.capture_output(3);
    fake.say("during");
    shows(&session, "during").await;
    assert_eq!(
        (capture.text(), short.text()),
        ("during".into(), "ing".into())
    );
    assert!(!format!("{capture:?}").contains("during"));
    drop(short);
    assert_eq!(lock(&session.shared.captures).len(), 1);
}

fn golden(name: &str) -> Value {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{dir}/{name}")).expect(name);
    serde_json::from_str(&text).expect(name)
}

fn cases<'a>(corpus: &'a Value, section: &str, want: usize) -> &'a [Value] {
    let cases = corpus[section].as_array().expect(section);
    assert_eq!(cases.len(), want, "{section}");
    cases
}

fn bytes(value: &Value) -> Vec<u8> {
    let bytes = value.as_array().expect("bytes").iter();
    bytes
        .map(|b| u8::try_from(b.as_u64().expect("a byte")).expect("a byte"))
        .collect()
}

#[test]
fn a_capture_keeps_the_tail_the_reference_keeps() {
    let corpus = golden("capture_golden.json");
    assert_eq!(corpus["default_max_chars"], DEFAULT_CAPTURE_CHARS);
    for case in cases(&corpus, "captures", 14) {
        // Below zero is not a size here; the reference reads it as one too.
        let max_chars = usize::try_from(case["max_chars"].as_i64().expect("an int"));
        let mut tail = capture::Tail::new(max_chars.unwrap_or(0));
        for chunk in case["chunks"].as_array().expect("chunks") {
            tail.append(chunk.as_str().expect("text"));
        }
        assert_eq!(tail.text(), case["text"], "{}", case["name"]);
    }
}

/// The options of a reference call, as this port names them.
fn telnet_options(kwargs: &Value) -> TelnetOptions {
    let mut options = TelnetOptions::default();
    for (key, value) in kwargs.as_object().expect("kwargs") {
        let size = || u16::try_from(value.as_u64().expect("size")).expect("size");
        match key.as_str() {
            "cols" => options.cols = size(),
            "rows" => options.rows = size(),
            "term" => value.as_str().expect("term").clone_into(&mut options.term),
            "connect_timeout" => {
                options.connect_timeout = Duration::from_secs_f64(value.as_f64().expect("seconds"));
            }
            "control_frames" => options.control_frames = value.as_bool().expect("a bool"),
            // The emulator here speaks CP437 and UTF-8 only.
            "receive_encoding" => assert!(value == "cp437" || value == "latin-1"),
            other => panic!("unknown option {other}"),
        }
    }
    options
}

#[test]
fn defaults_are_the_references() {
    let corpus = golden("session_adapters_golden.json");
    for section in ["telnet_defaults", "telnet_session_defaults"] {
        let want = &corpus[section];
        assert_eq!(want["receive_encoding"], Encoding::default().as_str());
        assert_eq!(telnet_options(want), TelnetOptions::default());
    }
    for section in ["ws_defaults", "ws_session_defaults"] {
        let (want, got) = (&corpus[section], WsSessionOptions::default());
        let shown = json!({
            "cols": got.cols,
            "rows": got.rows,
            "open_timeout": got.open_timeout.as_secs_f64(),
            "origin": got.ws.origin,
            "receive_encoding": got.receive_encoding.as_str(),
            "control_frames": got.control_frames,
        });
        for (key, value) in shown.as_object().expect("an object") {
            assert_eq!(value, &want[key], "{section} {key}");
        }
        assert_eq!(want["text_frame_encoding"], "latin-1");
        assert_eq!(got.ws.text_encoding, TextEncoding::Latin1);
        assert!(want["additional_headers"].is_null() && got.ws.headers.is_empty());
    }
}

#[tokio::test]
async fn text_is_coded_as_the_reference_codes_it() {
    let corpus = golden("session_adapters_golden.json");
    let (fake, session) = session(Options {
        send_encoding: SendEncoding::Cp437,
        ..Options::default()
    })
    .await;
    for case in cases(&corpus, "encodes", 10) {
        session
            .send(case["text"].as_str().expect("text"))
            .await
            .expect("send");
        let sent = lock(&fake.sent).pop().expect("sent");
        assert_eq!(sent, bytes(&case["bytes"]), "{}", case["name"]);
    }
    for case in cases(&corpus, "decodes", 7) {
        assert_eq!(decode_cp437(&bytes(&case["bytes"])), case["text"]);
        let capture = session.capture_output(64);
        fake.say(bytes(&case["bytes"]));
        until(&session, "captured", || capture.text() == case["text"]).await;
    }
}

/// What a case expects a session to do: dial once as told, send `hé\r` in its
/// encoding, and close once.
async fn replay(case: &Value, session: &TransportSession, fake: &Fake) -> ConnectOptions {
    session.connect().await.expect("connect");
    session.send("h\u{e9}\r").await.expect("send");
    session.close().await.expect("close");
    // The generator recorded the bytes one character each.
    let sent: Vec<String> = lock(&fake.sent)
        .iter()
        .map(|data| data.iter().map(|&b| char::from(b)).collect())
        .collect();
    assert_eq!(json!(sent), case["sent"], "{}", case["name"]);
    assert_eq!(
        json!(fake.disconnects.load(Ordering::SeqCst)),
        case["closes"]
    );
    let (host, port, options) = lock(&fake.connects).pop().expect("a connect");
    let dialed = &case["connected_with"];
    if case.get("host").is_some() {
        assert_eq!(dialed["args"], json!([host, port]));
    } else {
        assert_eq!(dialed["kwargs"]["host"], host);
        assert_eq!(dialed["kwargs"]["port"], port);
    }
    options
}

#[tokio::test]
async fn telnet_sessions_dial_as_the_reference_does() {
    let corpus = golden("connectsession_golden.json");
    for case in cases(&corpus, "telnet", 6) {
        let options = telnet_options(&case["kwargs"]);
        let fake = Arc::new(Fake::default());
        let (host, port) = (case["host"].as_str().expect("host"), 2323);
        let session = sessions::dialing(
            fake.clone(),
            host,
            port,
            options.connect_options(),
            Options {
                send_encoding: SendEncoding::Cp437,
                ..Options::default()
            },
        )
        .expect("size");
        let dialed = replay(case, &session, &fake).await;
        let got = json!({
            "cols": dialed.cols, "rows": dialed.rows,
            "term": dialed.term, "timeout": dialed.timeout.as_secs_f64(),
        });
        assert_eq!(got, case["connected_with"]["kwargs"], "{}", case["name"]);
    }
}

#[tokio::test]
async fn websocket_sessions_dial_as_the_reference_does() {
    let corpus = golden("connectsession_golden.json");
    for case in cases(&corpus, "websocket", 8) {
        let kwargs = &case["kwargs"];
        let headers = kwargs["additional_headers"].as_object();
        let options = WsSessionOptions {
            ws: crate::transports::WsOptions {
                origin: kwargs["origin"].as_str().map(str::to_owned),
                headers: headers
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), v.as_str().expect("a value").to_owned()))
                    .collect(),
                ..Default::default()
            },
            ..WsSessionOptions::default()
        };
        let fake = Arc::new(Fake::default());
        let url = case["url"].as_str().expect("url");
        let connect = options.connect_options(url);
        let session =
            sessions::dialing(fake.clone(), "", 0, connect, Options::default()).expect("size");
        let dialed = replay(case, &session, &fake).await.ws;
        // The keepalive settings have no counterpart here.
        let want = &case["connected_with"]["kwargs"];
        assert_eq!(dialed.url.as_deref(), want["url"].as_str());
        assert_eq!(dialed.origin.as_deref(), want["origin"].as_str());
        let got: Map<String, Value> = dialed
            .headers
            .into_iter()
            .map(|(k, v)| (k, v.into()))
            .collect();
        let want = want.get("additional_headers").cloned();
        assert_eq!(Value::Object(got), want.unwrap_or_else(|| json!({})));
    }
}
