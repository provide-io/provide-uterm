// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::VecDeque;

use super::*;
use proptest::prelude::*;

#[derive(Default)]
struct FakeSource {
    messages: VecDeque<String>,
    calls: usize,
}

impl TextSource for FakeSource {
    fn receive_text(&mut self) -> impl std::future::Future<Output = Option<String>> {
        self.calls += 1;
        std::future::ready(self.messages.pop_front())
    }
}

#[derive(Default)]
struct FakeSink {
    sent: Vec<String>,
    gone: bool,
}

impl TextSink for FakeSink {
    fn send_text(&mut self, text: String) -> impl std::future::Future<Output = bool> {
        self.sent.push(text);
        std::future::ready(!self.gone)
    }

    fn peer(&self) -> Option<(String, u16)> {
        Some(("10.0.0.1".to_owned(), 1234))
    }
}

fn reader(messages: &[&str]) -> WebSocketStreamReader<FakeSource> {
    WebSocketStreamReader::new(FakeSource {
        messages: messages.iter().map(|&m| m.to_owned()).collect(),
        calls: 0,
    })
}

// The cases of the Python tests/transports/test_websocket.py.

#[tokio::test]
async fn a_read_is_served_from_the_buffer_first() {
    let mut reader = reader(&["ABCD", "XX"]);
    assert_eq!(reader.read(2).await, b"AB");
    assert_eq!(reader.read(2).await, b"CD");
    assert_eq!(reader.source.calls, 1);
}

#[tokio::test]
async fn a_read_spans_messages() {
    assert_eq!(reader(&["A", "", "BCD"]).read(3).await, b"ABC");
}

#[tokio::test]
async fn a_disconnect_hands_over_what_is_left_then_nothing() {
    let mut reader = reader(&["AB"]);
    assert_eq!(reader.read(10).await, b"AB");
    assert!(reader.is_closed());
    let calls = reader.source.calls;
    assert_eq!(reader.read(1).await, b"");
    assert_eq!(reader.source.calls, calls, "a closed reader must not poll");
}

#[tokio::test]
async fn leftovers_survive_the_disconnect() {
    let mut reader = reader(&["ABCDE"]);
    assert_eq!(reader.read(3).await, b"ABC");
    assert_eq!(reader.read(1).await, b"D");
    assert_eq!(reader.read(9).await, b"E");
    assert_eq!(reader.read(9).await, b"");
}

#[tokio::test]
async fn text_is_encoded_as_asked() {
    assert_eq!(reader(&["é→"]).read(5).await, "é→".as_bytes());
    let source = FakeSource {
        messages: VecDeque::from(["é→".to_owned()]),
        calls: 0,
    };
    let mut latin1 = WebSocketStreamReader::with_encoding(source, TextEncoding::Latin1);
    assert_eq!(latin1.read(2).await, b"\xe9?");
}

#[tokio::test]
async fn a_huge_read_is_capped() {
    let message = "x".repeat(MAX_READ_BYTES + 5);
    let mut reader = reader(&[&message]);
    assert_eq!(reader.read(usize::MAX).await.len(), MAX_READ_BYTES);
    assert_eq!(reader.read(5).await.len(), 5);
}

#[tokio::test]
async fn writes_are_flushed_as_one_message() {
    let mut writer = WebSocketStreamWriter::new(FakeSink::default());
    writer.drain().await;
    writer.write(b"he").unwrap();
    writer.write(b"llo").unwrap();
    writer.drain().await;
    assert_eq!(writer.sink.sent, ["hello"]);
    assert_eq!(writer.peer(), Some(("10.0.0.1".to_owned(), 1234)));
}

/// The regression the persistent decoder exists for.
#[tokio::test]
async fn a_character_split_across_two_flushes_survives() {
    let mut writer = WebSocketStreamWriter::new(FakeSink::default());
    writer.write(b"x\xc3").unwrap();
    writer.drain().await;
    writer.write(b"\xa9").unwrap();
    writer.drain().await;
    assert_eq!(writer.sink.sent.concat(), "xé");
}

#[tokio::test]
async fn a_dangling_lead_byte_sends_nothing() {
    let mut writer = WebSocketStreamWriter::new(FakeSink::default());
    writer.write(b"\xc3").unwrap();
    writer.drain().await;
    assert_eq!(writer.sink.sent.len(), 0);
}

#[tokio::test]
async fn a_closed_writer_discards() {
    let mut writer = WebSocketStreamWriter::new(FakeSink::default());
    writer.write(b"queued").unwrap();
    writer.close();
    writer.write(b"late").unwrap();
    writer.drain().await;
    assert!(writer.sink.sent.is_empty() && writer.is_closed());
}

#[tokio::test]
async fn a_disconnect_while_sending_closes_the_writer() {
    let mut writer = WebSocketStreamWriter::new(FakeSink {
        gone: true,
        ..FakeSink::default()
    });
    writer.write(b"x").unwrap();
    writer.drain().await;
    assert!(writer.is_closed());
}

#[tokio::test]
async fn the_write_buffer_is_bounded() {
    let mut writer = WebSocketStreamWriter::new(FakeSink::default());
    writer.write(&vec![b'x'; MAX_PENDING_WRITE_BYTES]).unwrap();
    let error = writer.write(b"y").unwrap_err();
    assert!(
        matches!(error, TransportError::BufferFull { limit } if limit == MAX_PENDING_WRITE_BYTES)
    );
    writer.drain().await;
    writer.write(b"y").unwrap();
}

proptest! {
    /// However a text is cut into writes and flushes, it arrives whole.
    #[test]
    fn flushing_anywhere_preserves_text(text in "\\PC{0,24}", cuts in prop::collection::vec(1usize..5, 1..32)) {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let sent = runtime.block_on(async {
            let mut writer = WebSocketStreamWriter::new(FakeSink::default());
            let (mut rest, mut cuts) = (text.as_bytes(), cuts.iter().cycle());
            while !rest.is_empty() {
                let (chunk, tail) = rest.split_at(rest.len().min(*cuts.next().unwrap()));
                writer.write(chunk).unwrap();
                writer.drain().await;
                rest = tail;
            }
            writer.sink.sent.concat()
        });
        prop_assert_eq!(sent, text);
    }
}
