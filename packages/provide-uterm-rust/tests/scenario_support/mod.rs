// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The security scenarios every language's server is held to. Include it beside
//! `server_support`.
//!
//! `scripts/run_*_security_scenarios.py` runs a test here with a contract and
//! a file for what was observed, and compares. Run by hand, the test compares
//! by itself.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::path::PathBuf;

use serde_json::{json, Map, Value};

/// A contract, and where its runner wants the observations.
pub struct Contract {
    contract: Value,
    output: Option<PathBuf>,
}

impl Contract {
    /// Reads `spec/{name}.json`, or what `{variable}_CONTRACT` names.
    pub fn load(name: &str, variable: &str) -> Self {
        let named = std::env::var_os(format!("{variable}_CONTRACT")).map(PathBuf::from);
        let path = named.unwrap_or_else(|| {
            let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec");
            PathBuf::from(root).join(format!("{name}.json"))
        });
        let text = std::fs::read_to_string(path).unwrap();
        Self {
            contract: serde_json::from_str(&text).unwrap(),
            output: std::env::var_os(format!("{variable}_OUTPUT")).map(PathBuf::from),
        }
    }

    /// The scenarios this server has something to show for.
    pub fn scenarios(&self) -> impl Iterator<Item = &Value> {
        let scenarios = self.contract["scenarios"].as_array().unwrap();
        scenarios
            .iter()
            .filter(|scenario| claim(scenario)["status"] != "unserved")
    }

    /// An observation of `scenario`: `fields` over the contract's defaults.
    pub fn observe(&self, scenario: &Value, fields: Value) -> Value {
        let mut seen = Map::new();
        seen.insert("id".to_owned(), scenario["id"].clone());
        seen.insert("status".to_owned(), claim(scenario)["status"].clone());
        if let Some(defaults) = self.contract["result_defaults"].as_object() {
            seen.extend(defaults.clone());
        }
        seen.extend(super::server_support::object(fields));
        Value::Object(seen)
    }

    /// Hands the observations to the runner, or compares them without one.
    pub fn report(&self, observations: &[Value]) {
        assert!(!observations.is_empty());
        if let Some(output) = &self.output {
            let text = serde_json::to_string_pretty(observations).unwrap();
            std::fs::write(output, text + "\n").unwrap();
            return;
        }
        for (scenario, seen) in self.scenarios().zip(observations) {
            let mut expected = json!({"id": scenario["id"], "status": claim(scenario)["status"]});
            let all = expected.as_object_mut().unwrap();
            for part in [
                &self.contract["result_defaults"],
                &scenario["expected"],
                &claim(scenario)["expected"],
            ] {
                all.extend(part.as_object().cloned().unwrap_or_default());
            }
            assert_eq!(seen, &expected);
        }
    }
}

fn claim(scenario: &Value) -> &Value {
    &scenario["backends"]["rust"]
}

/// The strings of a list; none when it is absent.
pub fn strings(value: &Value) -> Vec<String> {
    let list = value.as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .map(|item| item.as_str().unwrap().to_owned())
        .collect()
}

/// A string that must be there.
pub fn string(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("no string: {value}"))
}
