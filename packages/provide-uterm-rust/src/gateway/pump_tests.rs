// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The session loop against scripted connections, and what is written to a
//! client; ported from the Go port's `loop_test.go` and `pump_test.go`.

use std::collections::VecDeque;
use std::sync::Arc;

use super::super::control::append_colormode;
use super::*;

const URL: &str = "ws://h.example/ws?x=1";

/// Ends each WebSocket as told, the last one over and over.
struct Script {
    ends: VecDeque<End>,
    urls: Vec<String>,
    waits: Vec<Duration>,
    stays: bool,
}

impl SessionIo for Script {
    fn pump(&mut self, url: &str) -> impl std::future::Future<Output = End> {
        self.urls.push(url.to_owned());
        assert!(self.urls.len() < 100, "runaway loop");
        std::future::ready(if self.ends.len() > 1 {
            self.ends.pop_front().unwrap()
        } else {
            self.ends[0].clone()
        })
    }

    fn reconnecting(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> {
        self.waits.push(delay);
        std::future::ready(self.stays)
    }
}

async fn run(ends: impl IntoIterator<Item = End>, options: &UpstreamOptions) -> Script {
    let mut script = Script {
        ends: ends.into_iter().collect(),
        urls: Vec::new(),
        waits: Vec::new(),
        stays: true,
    };
    run_session(&mut script, URL, options).await;
    script
}

fn redirect(path: &str) -> End {
    End::Redirect(path.to_owned())
}

#[tokio::test]
async fn stops_for_good_reasons() {
    for end in [End::ClientGone, End::Idle, End::Closed(Some(1000))] {
        let script = run([end], &UpstreamOptions::default()).await;
        assert_eq!(script.urls, [URL]);
        assert_eq!(script.waits.len(), 0);
    }
}

#[tokio::test]
async fn reconnects_up_to_the_limit() {
    let options = UpstreamOptions {
        max_reconnects: 3,
        ..UpstreamOptions::default()
    };
    for code in [None, Some(1006), Some(1001), Some(1011)] {
        let script = run([End::Closed(code)], &options).await;
        assert_eq!(script.urls, [URL; 4]);
        assert_eq!(script.waits, [options.reconnect_delay; 3]);
    }
}

#[tokio::test]
async fn follows_redirects_at_once() {
    let ends = [redirect("/game?room=5"), End::Closed(Some(1000))];
    let script = run(ends, &UpstreamOptions::default()).await;
    assert_eq!(script.urls, [URL, "ws://h.example/game?room=5"]);
    assert_eq!(script.waits.len(), 0);
}

#[tokio::test]
async fn a_redirect_renews_the_reconnects() {
    let options = UpstreamOptions {
        max_reconnects: 1,
        ..UpstreamOptions::default()
    };
    let lost = End::Closed(None);
    let script = run([lost.clone(), redirect("/b"), lost], &options).await;
    let b = "ws://h.example/b";
    assert_eq!(script.urls, [URL, URL, b, b]);
}

#[tokio::test]
async fn bad_redirects_end_the_session() {
    for path in ["//evil.example/", "https://evil.example/", "x"] {
        let script = run([redirect(path)], &UpstreamOptions::default()).await;
        assert_eq!(script.urls.len(), 1, "{path}");
    }
    let script = run([redirect("/again")], &UpstreamOptions::default()).await;
    assert_eq!(script.urls.len(), 6, "five redirects are followed");
}

#[tokio::test]
async fn stops_when_the_client_leaves_during_the_wait() {
    let mut script = Script {
        ends: [End::Closed(None)].into(),
        urls: Vec::new(),
        waits: Vec::new(),
        stays: false,
    };
    run_session(&mut script, URL, &UpstreamOptions::default()).await;
    assert_eq!((script.urls.len(), script.waits.len()), (1, 1));
}

/// Remembers what is written; hangs or fails on request.
#[derive(Clone, Default)]
struct Sink {
    written: Arc<Mutex<Vec<u8>>>,
    fail: bool,
    hang: bool,
}

impl ClientWriter for Sink {
    async fn write(&mut self, data: Vec<u8>) -> io::Result<()> {
        if self.hang {
            pending::<()>().await;
        }
        if self.fail {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.written.lock().unwrap().extend(data);
        Ok(())
    }
}

/// Input that arrives when the test sends it; closing the channel hangs up.
struct Typed(tokio::sync::mpsc::Receiver<Vec<u8>>);

impl ClientReader for Typed {
    async fn read(&mut self) -> Option<Vec<u8>> {
        self.0.recv().await
    }
}

fn output(sink: &Sink, color_mode: ColorMode) -> Output<Sink> {
    Output {
        writer: AsyncMutex::new(sink.clone()),
        color_mode,
        timeout: Duration::from_secs(5),
    }
}

/// DEL is left alone: server art uses it, and terminals ignore it.
#[tokio::test]
async fn output_suits_the_client() {
    for (mode, input, want) in [
        (
            ColorMode::Passthrough,
            &b"a\nb\r\nc\x7f\r\n\n"[..],
            &b"a\r\nb\r\nc\x7f\r\n\r\n"[..],
        ),
        (ColorMode::Passthrough, b"a\x7f\xff", b"a\x7f\xff"),
        (
            ColorMode::Mode256,
            b"\x1b[38;2;255;0;0mx",
            b"\x1b[38;5;196mx",
        ),
    ] {
        let sink = Sink::default();
        let result = output(&sink, mode).write_terminal(input).await;
        assert_eq!(result, Ok(()));
        assert_eq!(*sink.written.lock().unwrap(), want);
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_that_takes_no_output_is_gone() {
    for sink in [
        Sink {
            fail: true,
            ..Sink::default()
        },
        Sink {
            hang: true,
            ..Sink::default()
        },
    ] {
        let output = output(&sink, ColorMode::Passthrough);
        assert_eq!(output.write(Vec::new()).await, Ok(()));
        assert_eq!(output.write(b"x".to_vec()).await, Err(End::ClientGone));
    }
}

#[tokio::test(start_paused = true)]
async fn activity_postpones_the_timeout() {
    let start = Instant::now();
    let activity = Activity::new(Duration::from_secs(10));
    tokio::join!(activity.expired(), async {
        tokio::time::sleep(Duration::from_secs(7)).await;
        activity.touch();
    });
    assert_eq!(start.elapsed().as_secs(), 17);
}

fn session(
    capacity: usize,
) -> (
    tokio::sync::mpsc::Sender<Vec<u8>>,
    Sink,
    Session<Typed, Sink>,
) {
    let (typed, reader) = tokio::sync::mpsc::channel(capacity);
    let sink = Sink::default();
    let session = Session::new(
        Typed(reader),
        sink.clone(),
        IacNegotiator::passive(),
        &UpstreamOptions::default(),
        &GatewayLimits::default(),
    );
    (typed, sink, session)
}

/// A server that went without a word is dialled again.
#[tokio::test]
async fn a_server_that_does_not_answer_is_gone() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/t", listener.local_addr().unwrap());
    let (_typed, _, mut session) = session(1);
    let silent = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        // What the gateway says first.
        assert!(socket.next().await.unwrap().unwrap().is_text());
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(41)).await;
        tokio::time::resume();
        std::future::pending::<()>().await;
    };
    let end = tokio::select! {
        end = session.pump(&url) => end,
        () = silent => unreachable!(),
    };
    assert_eq!(end, End::Closed(None));
}

/// Input typed while nothing is connected waits; leaving is noticed.
#[tokio::test(start_paused = true)]
async fn waiting_to_reconnect() {
    let delay = Duration::from_secs(3);
    let (typed, sink, mut session) = session(4);
    typed.send(b"kept".to_vec()).await.unwrap();
    assert!(session.reconnecting(delay).await);
    assert_eq!(*sink.written.lock().unwrap(), RECONNECTING);
    // Input is waiting already, so nothing more is read.
    assert!(session.reconnecting(delay).await);
    assert_eq!(session.input.next().await.unwrap(), b"kept");
    drop(typed);
    let start = Instant::now();
    assert!(!session.reconnecting(delay).await);
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(session.input.next().await, None);
}

#[test]
fn opening_frames_come_in_order() {
    let (_typed, _, mut session) = session(1);
    session.token = ResumeToken::new("tok", Some(7));
    let frames = session.opening_frames();
    assert_eq!(frames.len(), 2);
    for part in [r#""type":"resume""#, r#""token":"tok""#, r#""player_id":7"#] {
        assert!(frames[0].contains(part), "{}", frames[0]);
    }
    assert!(frames[1].contains("supports_redirect"), "{}", frames[1]);
}

#[test]
fn appends_the_colormode() {
    for (url, mode, want) in [
        ("wss://h/ws", None, "wss://h/ws"),
        (
            "wss://h/ws",
            Some(ColorMode::Mode256),
            "wss://h/ws?colormode=256",
        ),
        (
            "wss://h/ws?x=1",
            Some(ColorMode::Mode16),
            "wss://h/ws?x=1&colormode=16",
        ),
        (
            "wss://h/",
            Some(ColorMode::Passthrough),
            "wss://h/?colormode=passthrough",
        ),
    ] {
        assert_eq!(append_colormode(url, mode), want);
    }
}
