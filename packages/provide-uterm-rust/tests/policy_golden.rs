// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the shared policy behaviour vectors.

#![cfg(test)]

use provide_uterm::policy::{Engine, Strict};
use serde_json::Value;

const GO_VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/policy/testdata/behavior_vectors.json"
);
const SPEC_VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../spec/behavior_vectors.json"
);

fn read(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn policy_cases() {
    for path in [GO_VECTORS, SPEC_VECTORS] {
        let vectors = read(path);
        let cases = vectors["policy_cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let flag = |key: &str| case[key].as_bool().unwrap();
            let got = Strict.can_perform(
                case["op"].as_str().unwrap(),
                case["role"].as_str().unwrap(),
                flag("lease_owned"),
                flag("session_active"),
            );
            assert_eq!(got.is_ok(), flag("allowed"), "{case}");
            assert_eq!(
                got.err().map(|e| e.to_string()).as_deref(),
                case["error"].as_str(),
                "{case}"
            );
        }
    }
}
