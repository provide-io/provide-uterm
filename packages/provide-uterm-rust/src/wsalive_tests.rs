// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use tokio::io::{duplex, DuplexStream};
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::WebSocketStream;

use super::*;

type Plain = WebSocketStream<DuplexStream>;

/// A socket that asks, and its other end, with room for `size` bytes on the way.
async fn pair(size: usize) -> (Alive<Plain>, Plain) {
    let (near, far) = duplex(size);
    let near = Plain::from_raw_socket(near, Role::Server, None).await;
    let far = Plain::from_raw_socket(far, Role::Client, None).await;
    (Alive::new(near), far)
}

fn text(received: Option<Result<Message, Error>>) -> String {
    received.unwrap().unwrap().into_text().unwrap().to_string()
}

#[tokio::test(start_paused = true)]
async fn whoever_does_not_answer_is_gone_after_forty_seconds() {
    let (mut near, mut far) = pair(1024).await;
    let begun = Instant::now();
    far.send(Message::text("one")).await.unwrap();
    assert_eq!(text(near.next().await), "one");
    // The silence counts from what was last heard.
    sleep(Duration::from_secs(5)).await;
    far.send(Message::text("two")).await.unwrap();
    assert_eq!(text(near.next().await), "two");
    let error = near.next().await.unwrap().unwrap_err();
    assert_eq!(error.to_string(), "IO error: keepalive ping timeout");
    let took = begun.elapsed().as_secs_f64();
    assert!((45.0..45.1).contains(&took), "{took}");
    assert!(near.next().await.is_none());
    assert_eq!(
        far.next().await.unwrap().unwrap(),
        Message::Ping(Bytes::new())
    );
    let Message::Close(Some(close)) = far.next().await.unwrap().unwrap() else {
        panic!("not closed");
    };
    let close = (u16::from(close.code), close.reason.as_str());
    assert_eq!(close, (1011, "keepalive ping timeout"));
}

#[tokio::test(start_paused = true)]
async fn whoever_answers_may_be_silent_for_long() {
    let (mut near, far) = pair(1024).await;
    let (mut sink, mut stream) = far.split();
    // Reading answers.
    let answering = async {
        let mut asked = 0;
        while let Some(Ok(message)) = stream.next().await {
            asked += usize::from(message.is_ping());
        }
        asked
    };
    let reading = async {
        loop {
            match near.next().await.unwrap().unwrap() {
                Message::Pong(_) => {}
                message => break message.into_text().unwrap().to_string(),
            }
        }
    };
    let speaking = async {
        sleep(Duration::from_secs(110)).await;
        sink.send(Message::text("still here")).await.unwrap();
    };
    tokio::select! {
        asked = answering => panic!("over after {asked}"),
        (said, ()) = async { tokio::join!(reading, speaking) } => assert_eq!(said, "still here"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_loses_nothing_by_it() {
    let (mut near, mut far) = pair(1024).await;
    let asked = tokio::time::timeout(Duration::from_secs(21), near.next());
    assert!(asked.await.is_err());
    // Answers, and says something, while nobody reads here.
    assert!(far.next().await.unwrap().unwrap().is_ping());
    far.send(Message::text("one")).await.unwrap();
    sleep(Duration::from_secs(90)).await;
    // The answer comes with it.
    let mut received = [near.next().await, near.next().await].map(|one| one.unwrap().unwrap());
    received.sort_by_key(Message::is_pong);
    assert_eq!(received[0], Message::text("one"));
    assert!(received[1].is_pong());
    // It is only asked again.
    let asked = tokio::time::timeout(Duration::from_secs(1), near.next());
    assert!(asked.await.is_err());
}

/// The question waits for room, as the writer does, and must not have the one
/// call that says there is some.
#[tokio::test(start_paused = true)]
async fn a_question_takes_nothing_from_who_writes() {
    let (near, mut far) = pair(64).await;
    let (mut sink, mut stream) = near.split();
    let reading = tokio::spawn(async move { while let Some(Ok(_)) = stream.next().await {} });
    let long = "x".repeat(10_000);
    let message = Message::text(long.clone());
    let writing = tokio::spawn(async move { sink.send(message).await });
    sleep(Duration::from_secs(25)).await;
    assert!(!writing.is_finished());
    let received = far.next().await;
    assert_eq!(text(received), long);
    let written = tokio::time::timeout(Duration::from_secs(1), writing).await;
    written.expect("in time").unwrap().unwrap();
    reading.abort();
}
