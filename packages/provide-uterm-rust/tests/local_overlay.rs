// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Local attachment parity with the other ports.
#![cfg(test)]

use provide_uterm::overlay::{LocalOverlay, OverlayEvent};
use serde::Deserialize;

#[derive(Deserialize)]
struct Spec {
    prompt: String,
    cols: usize,
    draw: String,
    repaint: String,
    invalid: Vec<(String, usize)>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    hex: Vec<Option<String>>,
    key: Option<char>,
}

#[test]
fn local_only() -> Result<(), Box<dyn std::error::Error>> {
    let spec: Spec =
        serde_json::from_str(&std::fs::read_to_string("../../spec/local_overlay.json")?)?;
    for (text, cols) in spec.invalid {
        assert!(LocalOverlay::new(&text, cols).is_err());
    }
    for case in spec.cases {
        let mut overlay = LocalOverlay::new(&spec.prompt, spec.cols)?;
        for (index, chunk) in case.hex.iter().enumerate() {
            assert_eq!(overlay.draw(), spec.draw);
            let event = if let Some(data) = chunk {
                overlay.feed(&hex::decode(data)?)
            } else {
                overlay.cancel()
            };
            let expected = if index + 1 < case.hex.len() {
                OverlayEvent::Pending
            } else {
                case.key.map_or(OverlayEvent::Cancelled, OverlayEvent::Key)
            };
            assert_eq!(event, expected, "{}", case.name);
        }
        assert!(overlay.draw().is_empty());
        assert_eq!(overlay.feed(b"y"), OverlayEvent::Cancelled);
        assert_eq!(overlay.restore(&spec.repaint), spec.repaint);
        assert!(overlay.restore("stale").is_empty());
    }
    Ok(())
}
