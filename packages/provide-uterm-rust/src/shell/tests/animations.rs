// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How an animation begins and ends, by the shared corpus `ushellanimation`.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::join_all;
use reqwest::Client;
use serde_json::{Map, Value};
use tokio::time::{sleep, timeout, Instant};
use url::Url;

use super::*;
use crate::serverauth::{client_along, Way};
use crate::serverconfig::EgressProxy;
use crate::shell::Guard;

const CORPUS: &str =
    include_str!("../../../../provide-uterm-ts/testdata/ushellanimation_golden.json");
const PATIENCE: Duration = Duration::from_secs(20);

/// The web behind a proxy, which is told the whole address of a page.
struct Proxied(SocketAddr);

#[async_trait]
impl Guard for Proxied {
    async fn client_for(&self, _: &Url) -> Result<Client, String> {
        let way = Way {
            addresses: vec![self.0.ip()],
            proxy: EgressProxy::parse(&format!("http://{}", self.0)).ok(),
        };
        client_along(PATIENCE, &way).map_err(|error| error.to_string())
    }
}

/// Serves `pages`, by their address, until the test process ends.
fn web(pages: Map<String, Value>) -> Web {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = vec![0; 4096];
            let read = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = request.split(' ').nth(1).unwrap();
            let page = pages[path].as_str().unwrap();
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n";
            let answer = format!("{head}Content-Length: {}\r\n\r\n{page}", page.len());
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    Web::guarded(Arc::new(Proxied(at)))
}

fn printed(frames: &[Frame]) -> Vec<String> {
    let printed = frames.iter().filter(|frame| frame["type"] == "term");
    printed
        .map(|frame| frame["data"].as_str().unwrap().to_owned())
        .collect()
}

/// Polls until `is_enough` of what was printed, or for as long as `limit`.
async fn seen(
    shell: &UshellConnector,
    limit: Duration,
    is_enough: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let mut seen = Vec::new();
    let poll = async {
        while !is_enough(&seen) {
            seen.extend(printed(&shell.poll_messages().await));
        }
    };
    let _ = timeout(limit, poll).await;
    seen
}

/// What differs in a row.
async fn differences(row: &Value, web: Web, frame: Duration) -> Vec<String> {
    let config = ConnectorConfig {
        web,
        ..ConnectorConfig::default()
    };
    let shell = UshellConnector::new("s1", config);
    shell.start();
    shell.poll_messages().await;
    let mut differ = Vec::new();
    for (number, step) in row["steps"].as_array().unwrap().iter().enumerate() {
        let mut saw = Vec::new();
        if let Some(keys) = step["type"].as_str() {
            let wrote = printed(&shell.handle_input(keys).await).concat();
            if wrote != step["wrote"] {
                differ.push(format!("{} {number}: wrote {wrote:?}", row["name"]));
            }
        } else if step["hold"] == true {
            assert_eq!(shell.handle_control("flow_pause").len(), 0);
            sleep(2 * frame).await;
        } else if step["release"] == true {
            assert_eq!(shell.handle_control("flow_resume").len(), 0);
        } else if let Some(count) = step["watch"].as_u64() {
            let count = usize::try_from(count).unwrap();
            saw = seen(&shell, PATIENCE, |seen| seen.len() >= count).await;
            saw.truncate(count);
        } else {
            assert_eq!(step["rest"], true);
            let is_at_prompt = |seen: &[String]| seen.iter().any(|text| text == PROMPT);
            saw = seen(&shell, 12 * frame, is_at_prompt).await;
        }
        let want = step["saw"].as_array().cloned().unwrap_or_default();
        if saw != want {
            differ.push(format!("{} {number}: saw {saw:?}", row["name"]));
        }
    }
    differ
}

#[tokio::test]
async fn animations_begin_and_end_as_the_reference_has_them() {
    let corpus: Value = serde_json::from_str(CORPUS).unwrap();
    assert_eq!(corpus["prompt"], PROMPT);
    let web = web(corpus["pages"].as_object().unwrap().clone());
    let frame = Duration::from_secs(1) / u32::try_from(corpus["fps"].as_u64().unwrap()).unwrap();
    let rows = corpus["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 11);
    let differ = join_all(rows.iter().map(|row| differences(row, web.clone(), frame))).await;
    assert!(differ.concat().is_empty(), "{differ:#?}");
}

/// What is typed is queued as it comes, and what an animation drew goes with it.
#[tokio::test]
async fn keys_do_not_wait_for_a_command() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let shell = Arc::new(UshellConnector::new("s1", ConnectorConfig::default()));
    shell.start();
    shell.poll_messages().await;
    shell.animate(AnimatedResult {
        frames: vec!["drawn".to_owned()],
        fps: 1000.0,
        looped: true,
    });
    sleep(Duration::from_millis(20)).await;
    let typing = Arc::clone(&shell);
    // Nobody answers.
    let line = format!("help clear\r\x03fetch {url}\r");
    let typing = tokio::spawn(async move { typing.type_keys(&line).await });
    let began = Instant::now();
    let mut got = String::new();
    while !got.contains(&url) || !got.contains("\x1b[0m ") {
        timeout(PATIENCE, shell.ready()).await.unwrap();
        got += &printed(&shell.take()).concat();
    }
    assert!(began.elapsed() < PATIENCE);
    let help = "clear \u{2014} erase the terminal screen (ANSI reset).\r\n";
    let echo = format!("help clear\r\n^C\r\nfetch {url}\r\n");
    timeout(PATIENCE, async {
        while !got.ends_with(&format!("{help}{PROMPT}{PROMPT}")) {
            sleep(Duration::from_millis(1)).await;
            got += &printed(&shell.take()).concat();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{got:?}"));
    assert!(got.contains(&echo), "{got:?}");
    assert!(!typing.is_finished());
    typing.abort();
}
