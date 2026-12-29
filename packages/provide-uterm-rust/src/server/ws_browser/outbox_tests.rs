// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays `slowbrowser_golden.json`, and what it does not say.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use futures_util::future::join_all;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use super::*;
use crate::controlchannel::encode_control_frame;

const CORPUS: &str = include_str!("../../../../provide-uterm-ts/testdata/slowbrowser_golden.json");
const IDLE: Duration = Duration::from_secs(600);
/// Until nothing moves any more, well before anybody gives up.
const SETTLED: Duration = Duration::from_millis(500);

/// The connection to one browser: a send is done once the browser read it.
struct Peer {
    may_read: Semaphore,
    reads_on: AtomicBool,
    got: Mutex<Vec<Value>>,
    closed: Mutex<Option<Value>>,
    asked: AtomicUsize,
    screen: Result<Option<String>, String>,
}

impl Peer {
    fn new(screen: Result<Option<String>, String>) -> Arc<Self> {
        Arc::new(Self {
            may_read: Semaphore::new(0),
            reads_on: AtomicBool::new(false),
            got: Mutex::default(),
            closed: Mutex::default(),
            asked: AtomicUsize::new(0),
            screen,
        })
    }

    fn reads(&self, frames: Option<usize>) {
        if frames.is_none() {
            self.reads_on.store(true, Ordering::SeqCst);
        }
        self.may_read.add_permits(frames.unwrap_or(1));
    }

    fn seen(&self) -> Value {
        json!({
            "got": *lock(&self.got),
            "closed": *lock(&self.closed),
            "asked": self.asked.load(Ordering::SeqCst),
        })
    }
}

struct Under(Arc<Peer>);

#[async_trait]
impl BrowserSocket for Under {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        if !self.0.reads_on.load(Ordering::SeqCst) {
            let permit = self.0.may_read.acquire().await;
            permit
                .map_err(|error| SocketError(error.to_string()))?
                .forget();
        }
        lock(&self.0.got).push(number(payload));
        Ok(())
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        *lock(&self.0.closed) = Some(json!([code, reason]));
        Ok(())
    }
}

#[async_trait]
impl Screens for Peer {
    async fn last(&self) -> Result<Option<String>, String> {
        self.screen.clone()
    }

    async fn ask(&self) {
        self.asked.fetch_add(1, Ordering::SeqCst);
    }
}

fn control(kind: &str, text: &str) -> String {
    let frame = json!({"type": kind, "x": text});
    encode_control_frame(frame.as_object().unwrap())
}

/// A frame of so many characters that begins with its number.
fn frame(number: usize, kind: &str, characters: usize) -> String {
    let head = format!("{number}|");
    let filled = |bare: usize| format!("{head}{}", ".".repeat(characters.saturating_sub(bare)));
    if kind == "term" {
        return filled(head.len());
    }
    control(kind, &filled(control(kind, &head).chars().count()))
}

fn number(frame: &str) -> Value {
    let head = frame.split('|').next().unwrap();
    match head.rsplit('"').next().unwrap() {
        "last" => json!("last screen"),
        number => json!(number.parse::<usize>().unwrap()),
    }
}

fn last_screen() -> String {
    control("snapshot", "last|")
}

fn attend(paces: &Arc<Paces>, peer: &Arc<Peer>) -> Attended {
    let under = Arc::new(Under(Arc::clone(peer)));
    let screens = Arc::<Peer>::clone(peer);
    Outbox::open(paces, "demo", under, screens, IDLE)
}

async fn replay(row: &Value) -> Value {
    let paces = Arc::<Paces>::default();
    let mut peers = Vec::new();
    for name in row["browsers"].as_object().unwrap().keys() {
        let peer = Peer::new(Ok(Some(last_screen())));
        let attended = attend(&paces, &peer);
        peers.push((name.clone(), peer, attended));
    }
    let gone = Arc::new(Mutex::new(vec![false; peers.len()]));
    let outboxes: Vec<Outbox> = peers
        .iter()
        .map(|(_, _, attended)| attended.outbox().clone())
        .collect();
    let mut count = 0;
    let mut sender: Option<tokio::task::JoinHandle<()>> = None;
    let mut said = Vec::new();
    for step in row["steps"].as_array().unwrap() {
        let mut now = step.clone();
        if let Some(frames) = step["at_once"].as_array() {
            let mut sending = Vec::new();
            for sent in frames {
                let characters = usize::try_from(sent[1].as_u64().unwrap()).unwrap();
                let payload = frame(count, sent[0].as_str().unwrap(), characters);
                let outboxes = outboxes.clone();
                sending.push(tokio::spawn(async move {
                    let sends = outboxes.iter().map(|outbox| outbox.send_text(&payload));
                    let sent = join_all(sends).await;
                    sent.iter().map(Result::is_err).collect::<Vec<_>>()
                }));
                count += 1;
            }
            // Each of them has begun, and none has waited for any time.
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            let (_, peer, _) = peers
                .iter()
                .find(|peer| peer.0 == step["then_reads"])
                .unwrap();
            peer.reads(None);
            for sent in sending {
                for (at, failed) in sent.await.unwrap().into_iter().enumerate() {
                    lock(&gone)[at] |= failed;
                }
            }
            tokio::time::sleep(SETTLED).await;
        } else if let Some(frames) = step["send"].as_array() {
            if let Some(sender) = sender.take() {
                sender.await.unwrap();
            }
            let mut payloads = Vec::new();
            for sent in frames {
                let characters = usize::try_from(sent[1].as_u64().unwrap()).unwrap();
                payloads.push(frame(count, sent[0].as_str().unwrap(), characters));
                count += 1;
            }
            let (outboxes, gone) = (outboxes.clone(), Arc::clone(&gone));
            let to_all = tokio::spawn(async move {
                for payload in &payloads {
                    let sends = outboxes.iter().enumerate().map(|(at, outbox)| {
                        let there = !lock(&gone)[at];
                        async move { there && outbox.send_text(payload).await.is_err() }
                    });
                    for (at, failed) in join_all(sends).await.into_iter().enumerate() {
                        lock(&gone)[at] |= failed;
                    }
                }
            });
            tokio::time::sleep(SETTLED).await;
            now["held_up"] = json!(!to_all.is_finished());
            sender = Some(to_all);
        } else if let Some(name) = step["reads"].as_str() {
            let frames = step["frames"].as_u64();
            let (_, peer, _) = peers.iter().find(|peer| peer.0 == name).unwrap();
            peer.reads(frames.map(|frames| usize::try_from(frames).unwrap()));
            tokio::time::sleep(SETTLED).await;
        } else if step["silent"] == true {
            tokio::time::sleep(HOLD_UP * 2).await;
        } else {
            assert_eq!(step["idle"], true, "an unknown step {step}");
            tokio::time::sleep(IDLE * 2).await;
        }
        said.push(now);
    }
    if let Some(sender) = sender {
        sender.await.unwrap();
    }
    tokio::time::sleep(SETTLED).await;
    let browsers: serde_json::Map<String, Value> = peers
        .iter()
        .map(|(name, peer, _)| (name.clone(), peer.seen()))
        .collect();
    drop(peers);
    assert!(
        lock(&paces.0).paces.is_empty(),
        "a session is not forgotten"
    );
    json!({"name": row["name"], "steps": said, "browsers": browsers})
}

#[tokio::test(start_paused = true)]
async fn slow_browsers_get_what_the_reference_sends_them() {
    let corpus: Value = serde_json::from_str(CORPUS).unwrap();
    let limits = json!({"waiting": MAX_WAITING_CHARS, "far_behind": FAR_BEHIND_CHARS});
    assert_eq!(corpus["limits"], limits);
    let rows = corpus["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 22);
    for row in rows {
        assert_eq!(&replay(row).await, row, "{}", row["name"]);
    }
}

#[tokio::test(start_paused = true)]
async fn what_waits_goes_out_before_a_close_and_nothing_after() {
    let peer = Peer::new(Ok(Some(last_screen())));
    let attended = attend(&Arc::default(), &peer);
    let outbox = attended.outbox().clone();
    outbox.send_text(&frame(0, "other", 40)).await.unwrap();
    outbox.send_text(&frame(1, "other", 40)).await.unwrap();
    let (closed, ()) = tokio::join!(outbox.close(1000, "bye"), async { peer.reads(None) });
    closed.unwrap();
    let seen = json!({"got": [0, 1], "closed": [1000, "bye"], "asked": 0});
    assert_eq!(peer.seen(), seen);
    outbox.send_text("2|").await.unwrap_err();
}

#[tokio::test(start_paused = true)]
async fn a_close_does_not_wait_long_for_one_that_reads_nothing() {
    let peer = Peer::new(Ok(Some(last_screen())));
    let attended = attend(&Arc::default(), &peer);
    attended.outbox().send_text("0|").await.unwrap();
    let began = tokio::time::Instant::now();
    attended.outbox().close(1000, "bye").await.unwrap();
    assert_eq!(began.elapsed(), LAST_WORDS);
    peer.reads(None);
    tokio::time::sleep(SETTLED).await;
    // The frame that was on its way, and only the first close.
    assert_eq!(
        peer.seen(),
        json!({"got": [0], "closed": [1000, "bye"], "asked": 0})
    );
}

#[tokio::test(start_paused = true)]
async fn a_frame_is_not_lost_with_whoever_sends_it() {
    let peer = Peer::new(Ok(Some(last_screen())));
    let attended = attend(&Arc::default(), &peer);
    let gave_up = timeout(PATIENCE / 2, attended.outbox().send_text("0|")).await;
    gave_up.unwrap_err();
    attended.outbox().send_text("1|").await.unwrap();
    peer.reads(None);
    tokio::time::sleep(SETTLED).await;
    assert_eq!(peer.seen()["got"], json!([0, 1]));
}

#[tokio::test(start_paused = true)]
async fn one_that_may_not_see_the_screen_is_closed() {
    let peer = Peer::new(Err("the policy does not answer".to_owned()));
    let attended = attend(&Arc::default(), &peer);
    for number in 0..18 {
        let line = frame(number, "term", 64 * 1024);
        attended.outbox().send_text(&line).await.unwrap();
    }
    peer.reads(None);
    tokio::time::sleep(SETTLED).await;
    let seen = json!({"got": [0], "closed": [TOO_SLOW, TOO_SLOW_REASON], "asked": 0});
    assert_eq!(peer.seen(), seen);
    assert!(attended.outbox().too_slow());
}

#[tokio::test(start_paused = true)]
async fn one_without_a_screen_asks_for_one() {
    let peer = Peer::new(Ok(None));
    let attended = attend(&Arc::default(), &peer);
    for number in 0..18 {
        let line = frame(number, "term", 64 * 1024);
        attended.outbox().send_text(&line).await.unwrap();
    }
    peer.reads(None);
    tokio::time::sleep(SETTLED).await;
    assert_eq!(peer.seen(), json!({"got": [0], "closed": null, "asked": 1}));
    assert!(!attended.outbox().too_slow());
}

#[tokio::test(start_paused = true)]
async fn nothing_goes_out_when_the_handler_is_done() {
    let peer = Peer::new(Ok(Some(last_screen())));
    let paces = Arc::<Paces>::default();
    let attended = attend(&paces, &peer);
    let outbox = attended.outbox().clone();
    for frame in ["0|", "1|"] {
        outbox.send_text(frame).await.unwrap();
    }
    drop(attended);
    peer.reads(None);
    tokio::time::sleep(SETTLED).await;
    outbox.send_text("2|").await.unwrap_err();
    assert_eq!(peer.seen(), json!({"got": [], "closed": null, "asked": 0}));
    assert!(lock(&paces.0).paces.is_empty());
}

#[test]
fn output_is_what_the_next_screen_makes_up_for() {
    for output in [
        "text",
        "",
        "{\"type\":\"hello\"}",
        &control("snapshot", "x"),
    ] {
        assert!(is_output(output), "{output:?}");
    }
    let spaced = format!("{DLE}{STX}00000014:{{\"type\": \"snapshot\"}}");
    assert!(is_output(&spaced));
    for other in [
        control("hello", "x"),
        control("hello", "\"type\":\"snapshot\""),
    ] {
        assert!(!is_output(&other), "{other:?}");
    }
}
