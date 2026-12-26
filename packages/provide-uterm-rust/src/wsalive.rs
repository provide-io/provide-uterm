// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Finds out that whoever is at the other end of a WebSocket is gone without
//! having said so: a computer that sleeps, a network that is no more.

use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use tokio::time::{sleep, Instant, Sleep};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::defaults::{WS_PING_INTERVAL, WS_PING_TIMEOUT};

/// How long the other end says nothing before it is asked.
const EVERY: Duration = Duration::from_secs(WS_PING_INTERVAL);
/// How long it has for its answer.
const WITHIN: Duration = Duration::from_secs(WS_PING_TIMEOUT);

/// Why reading fails whose other end does not answer.
#[derive(Debug, thiserror::Error)]
#[error("keepalive ping timeout")]
struct Unanswered;

/// Whether that is what `error` says. The code the connection is closed with is
/// 1011 then, and the reason this text.
pub(crate) fn unanswered(error: &Error) -> Option<(u16, String)> {
    let Error::Io(error) = error else {
        return None;
    };
    let is_it = error
        .get_ref()
        .is_some_and(<dyn std::error::Error + Send + Sync>::is::<Unanswered>);
    is_it.then(|| (CloseCode::Error.into(), Unanswered.to_string()))
}

/// How far a question is on its way.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Question {
    Waits,
    IsWritten,
    IsSent,
}

/// A WebSocket whose other end is asked whether it is there after 20 seconds of
/// silence. Without an answer in 20 more it is closed with 1011, and reading it
/// fails.
///
/// It asks while it is read. A reader that is slow with what it has read loses
/// no connection by that: what has come meanwhile is an answer.
pub(crate) struct Alive<S> {
    socket: S,
    heard: Instant,
    asked: Option<(Instant, Question)>,
    timer: Pin<Box<Sleep>>,
    /// Who waits to write. The socket wakes only the last one that asked it, and
    /// that may be the reader with its question.
    writer: Option<Waker>,
    is_over: bool,
}

impl<S> Alive<S>
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Unpin,
{
    pub(crate) fn new(socket: S) -> Self {
        Self {
            socket,
            heard: Instant::now(),
            asked: None,
            timer: Box::pin(sleep(EVERY)),
            writer: None,
            is_over: false,
        }
    }

    /// Gets the question on its way. That it cannot be written is no answer
    /// either.
    fn ask(&mut self, cx: &mut Context<'_>) {
        let writer = self.writer.take();
        if self.poll_ask(cx).is_pending() {
            self.writer = writer;
        } else if let Some(writer) = writer {
            writer.wake();
        }
    }

    fn poll_ask(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let Some((_, question)) = &mut self.asked else {
            return Poll::Ready(());
        };
        if *question == Question::Waits {
            if ready!(self.socket.poll_ready_unpin(cx)).is_ok() {
                // Reading says what is wrong, if anything is.
                let _ = self.socket.start_send_unpin(Message::Ping(Bytes::new()));
            }
            *question = Question::IsWritten;
        }
        if *question == Question::IsWritten {
            let _ = ready!(self.socket.poll_flush_unpin(cx));
            *question = Question::IsSent;
        }
        Poll::Ready(())
    }

    /// Says why, to whoever may still hear it, and ends.
    fn give_up(&mut self, cx: &mut Context<'_>) -> Error {
        self.is_over = true;
        let close = CloseFrame {
            code: CloseCode::Error,
            reason: Unanswered.to_string().into(),
        };
        if self.socket.poll_ready_unpin(cx).is_ready() {
            let _ = self.socket.start_send_unpin(Message::Close(Some(close)));
            let _ = self.socket.poll_flush_unpin(cx);
        }
        if let Some(writer) = self.writer.take() {
            writer.wake();
        }
        Error::Io(io::Error::new(io::ErrorKind::TimedOut, Unanswered))
    }

    /// Notes who waits to write.
    fn waits<T>(&mut self, cx: &Context<'_>, polled: Poll<T>) -> Poll<T> {
        self.writer = polled.is_pending().then(|| cx.waker().clone());
        polled
    }
}

impl<S> Stream for Alive<S>
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Unpin,
{
    type Item = Result<Message, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let me = self.get_mut();
        if me.is_over {
            return Poll::Ready(None);
        }
        if let Poll::Ready(received) = me.socket.poll_next_unpin(cx) {
            (me.heard, me.asked) = (Instant::now(), None);
            return Poll::Ready(received);
        }
        loop {
            me.ask(cx);
            ready!(me.timer.as_mut().poll(cx));
            let due = me.asked.map_or(me.heard + EVERY, |(at, _)| at + WITHIN);
            let now = Instant::now();
            if now < due {
                // It has been heard since.
                me.timer.as_mut().reset(due);
            } else if me.asked.is_some() {
                return Poll::Ready(Some(Err(me.give_up(cx))));
            } else {
                me.asked = Some((now, Question::Waits));
                me.timer.as_mut().reset(now + WITHIN);
            }
        }
    }
}

impl<S> Sink<Message> for Alive<S>
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Unpin,
{
    type Error = Error;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        let me = self.get_mut();
        let polled = me.socket.poll_ready_unpin(cx);
        me.waits(cx, polled)
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Error> {
        self.get_mut().socket.start_send_unpin(message)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        let me = self.get_mut();
        let polled = me.socket.poll_flush_unpin(cx);
        me.waits(cx, polled)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        let me = self.get_mut();
        let polled = me.socket.poll_close_unpin(cx);
        me.waits(cx, polled)
    }
}

#[cfg(test)]
#[path = "wsalive_tests.rs"]
mod tests;
