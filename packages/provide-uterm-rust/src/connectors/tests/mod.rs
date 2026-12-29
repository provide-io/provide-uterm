// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Go port's unit tests, over a scripted transport where Go uses one, the
//! `CPython` corpora the TypeScript port keeps, and the limits added here.

mod base;
mod config;
mod egress;
mod golden;
mod permanent;
mod shell;
mod ushell;

#[cfg(unix)]
mod capture;
#[cfg(unix)]
mod ptytransport;

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::Notify;

use super::base::{lock, Label, TransportConnector};
use super::remote::{session_with, Dialer, Target};
use super::Connector;
use crate::emulator::Encoding;
use crate::pty::InputMode;
use crate::termsession::SendEncoding;
use crate::transports::{
    CloseInitiator, ConnectOptions, ConnectionTransport, TransportClose, TransportClosedError,
    TransportError, TransportFuture,
};

const SOON: Duration = Duration::from_secs(20);

/// Receives what is queued, then waits like a quiet peer.
#[derive(Default)]
struct Fake {
    queue: Mutex<VecDeque<Result<Vec<u8>, TransportError>>>,
    queued: Notify,
    sent: Mutex<Vec<Vec<u8>>>,
    refuses: AtomicBool,
    /// Whether what is sent finds the peer gone.
    is_gone: AtomicBool,
    peer: Option<IpAddr>,
    connects: AtomicUsize,
    disconnects: AtomicUsize,
}

impl Fake {
    fn queue(&self, received: Result<Vec<u8>, TransportError>) {
        lock(&self.queue).push_back(received);
        self.queued.notify_one();
    }
}

impl ConnectionTransport for Arc<Fake> {
    fn connect<'a>(&'a self, _: &'a str, _: u16, _: &'a ConnectOptions) -> TransportFuture<'a, ()> {
        Box::pin(async {
            if self.refuses.load(Ordering::SeqCst) {
                return Err(TransportError::Other("boom".into()));
            }
            self.connects.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        let sent = if self.is_gone.load(Ordering::SeqCst) {
            let close = TransportClose::new(CloseInitiator::Remote);
            Err(TransportClosedError::new("Send failed", close).into())
        } else {
            lock(&self.sent).push(data.to_vec());
            Ok(())
        };
        Box::pin(std::future::ready(sent))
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
            let next = tokio::time::timeout(within, next).await;
            next.unwrap_or_else(|_| Ok(Vec::new()))
        })
    }

    fn is_connected(&self) -> bool {
        true
    }
}

impl Dialer for Arc<Fake> {
    fn peer(&self) -> Option<IpAddr> {
        self.peer
    }
}

fn target(block_internal: bool) -> Arc<Target> {
    Arc::new(Target {
        host: "127.0.0.1".into(),
        port: 1,
        options: ConnectOptions::default(),
        block_internal,
        refusal: None,
    })
}

fn fake_connector(fake: &Arc<Fake>, input_mode: InputMode) -> TransportConnector {
    let label = Label {
        session_id: "fake-sess".into(),
        kind: "fake",
        upstream: vec![("upstream", "fake://local".into())],
    };
    let fake = Arc::clone(fake);
    let build = move || {
        let (send, receive) = (SendEncoding::Utf8, Encoding::Cp437);
        session_with(Arc::clone(&fake), target(false), send, receive)
    };
    TransportConnector::new(label, input_mode, Box::new(build))
}

fn config(value: &Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    let waiting = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    let waited = tokio::time::timeout(SOON, waiting).await;
    waited.unwrap_or_else(|_| panic!("never: {what}"));
}

async fn shows(connector: &dyn Connector, text: &str) {
    let shown = || connector.snapshot().screen.contains(text);
    let waited = tokio::time::timeout(SOON, eventually(text, shown)).await;
    waited.unwrap_or_else(|_| panic!("never {text:?} in {}", connector.snapshot().screen));
}
