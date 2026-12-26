// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What whoever comes late to a shell sees, by the shared corpus `ushellscreen`.

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::*;
use crate::shell::kept::{KeptScreen, KEPT_CHARS, KEPT_LINES};

const CORPUS: &str = include_str!("../../../../provide-uterm-ts/testdata/ushellscreen_golden.json");

fn corpus() -> Value {
    serde_json::from_str(CORPUS).unwrap()
}

#[test]
fn what_is_kept() {
    let corpus = corpus();
    assert_eq!(
        (&corpus["lines"], &corpus["chars"]),
        (&KEPT_LINES.into(), &KEPT_CHARS.into())
    );
    let rows = corpus["kept"].as_array().unwrap();
    assert_eq!(rows.len(), 30);
    let mut differ = Vec::new();
    for row in rows {
        let mut kept = KeptScreen::default();
        for step in row["steps"].as_array().into_iter().flatten() {
            kept.add(step[0].as_str().unwrap());
            if kept.text() != step[1] {
                differ.push(format!("{}: {:?}", row["name"], kept.text()));
            }
        }
        let Some(made) = row["made"].as_array() else {
            continue;
        };
        let pieces = made.iter().map(|piece| {
            let times = usize::try_from(piece[1].as_u64().unwrap()).unwrap();
            piece[0].as_str().unwrap().repeat(times)
        });
        kept.add(&pieces.collect::<String>());
        let length = kept.text().chars().count();
        let hash = hex::encode(Sha256::digest(kept.text()));
        if row["length"] != length || row["sha256"] != hash {
            differ.push(format!("{}: {length} characters", row["name"]));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}

#[tokio::test]
async fn the_screen_of_a_session() {
    let corpus = corpus();
    let rows = corpus["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    for row in rows {
        let shell = UshellConnector::new("s1", ConnectorConfig::default());
        shell.start();
        let before = shell.snapshot();
        assert_eq!(before["screen"], corpus["before"]["screen"]);
        assert_eq!(before["cursor"], corpus["before"]["cursor"]);
        shell.poll_messages().await;
        for step in row["steps"].as_array().unwrap() {
            if let Some(keys) = step["type"].as_str() {
                shell.handle_input(keys).await;
            } else {
                assert_eq!(step["clear"], true);
                assert_eq!(shell.clear().len(), 1);
            }
            assert_eq!(
                shell.snapshot()["screen"],
                step["screen"],
                "{}",
                row["name"]
            );
        }
    }
}

#[tokio::test]
async fn the_welcome_announces_the_current_mode() {
    use crate::pty::InputMode;

    let corpus = corpus();
    let modes = corpus["modes"].as_array().unwrap();
    assert_eq!(modes.len(), 4);
    for row in modes {
        let config = ConnectorConfig {
            input_mode: InputMode::from_name(row["configured"].as_str().unwrap()).unwrap(),
            ..ConnectorConfig::default()
        };
        let shell = UshellConnector::new("s1", config);
        shell.start();
        if let Some(mode) = row["set_before"].as_str() {
            let _ = shell.set_mode(InputMode::from_name(mode).unwrap());
        }
        assert_eq!(shell.poll_messages().await[0]["input_mode"], row["welcome"]);
    }
}
