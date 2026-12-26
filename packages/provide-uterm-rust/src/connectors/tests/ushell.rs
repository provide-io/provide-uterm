// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The command shell as a session. What it does on a server is in
//! `tests/cli_server_ushell.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Map;

use super::super::{build, Connector, ConnectorError, Notice};
use crate::pty::InputMode;
use crate::shell::{BANNER, CLEAR_SCREEN, PROMPT};

type Told = Arc<Mutex<Vec<String>>>;

fn told_by(connector: &dyn Connector) -> Told {
    let told = Told::default();
    let telling = Arc::clone(&told);
    connector.add_watch(Box::new(move |notice| {
        telling.lock().expect("told").push(match notice {
            Notice::Text(text) => text.to_owned(),
            Notice::Mode(InputMode::Open) => "(open)".to_owned(),
            Notice::Repaint => "(repaint)".to_owned(),
            other => panic!("{other:?}"),
        });
    }));
    told
}

fn ushell() -> Box<dyn Connector> {
    let config = Map::from_iter([("send".to_owned(), 1.into())]);
    build("s", "S", "ushell", &config).expect("built")
}

/// Waits until `told` ends with `last`, and takes it.
async fn until_told(told: &Told, last: &str) -> Vec<String> {
    let waiting = async {
        loop {
            {
                let mut told = told.lock().expect("told");
                if told.last().is_some_and(|told| told.ends_with(last)) {
                    return std::mem::take(&mut *told);
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let told = tokio::time::timeout(Duration::from_secs(20), waiting).await;
    told.unwrap_or_else(|_| panic!("no {last:?}"))
}

#[tokio::test]
async fn it_tells_what_it_shows_once_the_hub_knows_of_it() {
    let connector = ushell();
    assert!(!connector.has_screen());
    connector.handle_input("x").await.expect("dropped");
    connector.start().await.expect("up");
    connector.start().await.expect("up already");
    assert!(connector.has_screen() && connector.is_connected());
    let told = told_by(&*connector);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(told.lock().expect("told").is_empty());
    let empty = connector.snapshot();
    assert_eq!((empty.screen.as_str(), empty.cursor.y), ("", 0));

    let refused = connector.set_mode("shared").expect_err("no mode");
    assert!(matches!(refused, ConnectorError::InvalidMode(_)));
    connector.set_mode("hijack").expect("a mode");
    let welcome = format!("{BANNER}{PROMPT}");
    let want = ["(repaint)", "(open)", welcome.as_str()];
    assert_eq!(until_told(&told, &welcome).await, want);
    let shown = connector.snapshot();
    assert_eq!(shown.screen, welcome);
    assert_eq!((shown.cols, shown.rows, shown.cursor.y), (80, 24, 1));
    assert_eq!(shown.screen_hash.len(), 16);
    assert!(shown.cursor_at_end && shown.captured_at > 1.6e9);

    connector.handle_input("no\r").await.expect("typed");
    let typed = until_told(&told, PROMPT).await;
    assert_eq!(typed[0], "no\r\n");
    connector.handle_control("pause");
    connector.clear();
    let cleared = format!("{CLEAR_SCREEN}{PROMPT}");
    let told_so = until_told(&told, &cleared).await;
    assert_eq!(told_so, std::slice::from_ref(&cleared));
    connector.handle_control("snapshot_request");
    assert_eq!(until_told(&told, "(repaint)").await.len(), 1);
    assert_eq!(connector.snapshot().screen, cleared);
    assert!(connector.analysis().contains("ushell analysis"));
    assert!(connector.events().is_empty());

    connector.stop().await.expect("down");
    assert!(!connector.is_connected());
    connector.handle_input("x\r").await.expect("dropped");
    connector.start().await.expect("up again");
    connector.handle_input("again\r").await.expect("typed");
    assert_eq!(until_told(&told, PROMPT).await[0], "again\r\n");
}

/// What is typed while a command runs waits, but not without end.
#[tokio::test]
async fn too_much_that_waits_is_refused() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bound");
    let connector = ushell();
    connector.start().await.expect("up");
    let line = format!("fetch http://{}/\r", listener.local_addr().expect("one"));
    connector.handle_input(&line).await.expect("typed");
    let mut waiting = 0;
    let busy = loop {
        match connector.handle_input("x").await {
            Ok(()) => waiting += 1,
            Err(error) => break error,
        }
    };
    assert!(matches!(busy, ConnectorError::Busy), "{busy}");
    assert!((1023..=1025).contains(&waiting), "{waiting}");
}
