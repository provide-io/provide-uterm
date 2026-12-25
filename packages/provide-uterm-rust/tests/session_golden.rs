// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` `expect` and `io` corpora of the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use provide_uterm::session::*;
use serde_json::Value;

const EXPECT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/expect_golden.json"
);
const IO: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/io_golden.json"
);

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[derive(Default)]
struct Fixed {
    screen: String,
    sent: Mutex<Vec<String>>,
}

impl Fixed {
    fn current(&self) -> Snapshot {
        Snapshot {
            screen: self.screen.clone(),
            ..Snapshot::default()
        }
    }
}

#[async_trait]
impl ExpectSession for Fixed {
    async fn send(&self, _: &str) -> Result<(), BoxError> {
        Ok(())
    }
    fn snapshot(&self) -> Snapshot {
        self.current()
    }
    fn screen_change_seq(&self) -> u64 {
        0
    }
    async fn wait_for_screen_change(&self, _: Duration, _: u64) -> Result<bool, BoxError> {
        Ok(false)
    }
}

#[async_trait]
impl Session for Fixed {
    async fn wait_for_update(&self, _: Duration) -> Result<bool, BoxError> {
        Ok(false)
    }
    fn snapshot(&self) -> Snapshot {
        self.current()
    }
    async fn send(&self, data: &str) -> Result<(), BoxError> {
        self.sent.lock().unwrap().push(data.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn expect_matches() {
    let doc = load(EXPECT);
    assert_eq!(
        doc["default_timeout_ms"]
            .as_u64()
            .map(Duration::from_millis),
        Some(DEFAULT_EXPECT_TIMEOUT)
    );
    let cases = doc["matches"].as_array().unwrap();
    assert_eq!(cases.len(), 19);
    for case in cases {
        let session = Fixed {
            screen: case["screen"].as_str().unwrap().to_owned(),
            ..Fixed::default()
        };
        let options = ExpectOptions {
            expect_text: case["expect_text"].as_str().map(str::to_owned),
            expect_regex: case["expect_regex"].as_str().map(str::to_owned),
            ..ExpectOptions::default()
        };
        let got = send_and_expect(&session, "", &options).await.unwrap();
        assert_eq!(
            got.matched_text.as_deref(),
            case["matched"].as_str(),
            "{case}"
        );
    }
}

#[tokio::test]
async fn io_defaults_and_sends() {
    let doc = load(IO);
    let defaults = &doc["defaults"];
    let millis = |key: &str| Duration::from_millis(defaults[key].as_u64().unwrap());
    assert_eq!(millis("prompt_timeout_ms"), DEFAULT_PROMPT_TIMEOUT);
    assert_eq!(
        millis("prompt_read_interval_ms"),
        DEFAULT_PROMPT_READ_INTERVAL
    );
    assert_eq!(
        defaults["prompt_require_idle"],
        WaitOptions::default().require_idle
    );
    assert_eq!(
        defaults["prompt_idle_grace_ratio"].as_f64(),
        Some(DEFAULT_PROMPT_IDLE_GRACE_RATIO)
    );
    assert_eq!(
        InputType::from(defaults["input_type"].as_str().unwrap()),
        InputType::default()
    );
    assert_eq!(
        defaults["wait_after_sec"].as_f64(),
        Some(DEFAULT_WAIT_AFTER.as_secs_f64())
    );

    let cases = doc["sends"].as_array().unwrap();
    assert_eq!(cases.len(), 12);
    for case in cases {
        let session = Fixed::default();
        let input_type = case["input_type"]
            .as_str()
            .map_or_else(InputType::default, InputType::from);
        InputSender::new(&session)
            .send_input(
                case["keys"].as_str().unwrap(),
                input_type,
                Some(Duration::ZERO),
            )
            .await
            .unwrap();
        let sent = serde_json::json!(*session.sent.lock().unwrap());
        assert_eq!(sent, case["sent"], "{case}");
    }
}
