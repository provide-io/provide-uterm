// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the Go port's `CPython` differential golden in place, plus Go's scan
//! of repository `rules.json` files.

// Golden helpers sit outside `#[test]` fns, and a broken corpus must fail loudly.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use provide_uterm::detection::{
    auto_detect_input_type, check_ruleset_re2, extract_kv, BufferManager, FlowEngine,
    PromptDetector, RuleSet,
};
use serde_json::{json, Map, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/detection/testdata/differential_golden.json"
);

fn family(name: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(GOLDEN).expect("read golden");
    let golden: Value = serde_json::from_str(&text).expect("parse");
    let cases = golden[name].as_array().expect("array").clone();
    assert!(!cases.is_empty(), "no {name} in golden");
    cases
}

fn object(v: &Value) -> Map<String, Value> {
    v.as_object().expect("object").clone()
}

fn text(v: &Value) -> &str {
    v.as_str().expect("string")
}

fn ruleset(v: &Value) -> RuleSet {
    RuleSet::from_json(v.to_string().as_bytes()).expect("rules")
}

#[test]
fn differential_detector_cases() {
    for case in family("detector_cases") {
        let patterns = if let Some(rules) = case.get("rules") {
            ruleset(rules).to_prompt_patterns()
        } else {
            let items = case["patterns"].as_array().expect("patterns");
            items.iter().map(object).collect()
        };
        let snapshot = object(&case["snapshot"]);
        let found = PromptDetector::new(patterns).detect_prompt(&snapshot);
        let result = if let Some(m) = found {
            let screen = snapshot.get("screen").and_then(Value::as_str);
            let kv = extract_kv(screen.unwrap_or(""), &m.kv_extract).unwrap_or_default();
            json!({"matched": true, "prompt_id": m.prompt_id,
                "input_type": m.input_type, "kv_data": kv})
        } else {
            json!({"matched": false})
        };
        assert_eq!(result, case["expected"], "{}", case["name"]);
    }
}

#[test]
fn differential_flow_cases() {
    for case in family("flow_cases") {
        let mut engine = FlowEngine::new(&ruleset(&case["rules"]));
        let cursor = case["cursor"]
            .as_array()
            .filter(|c| c.len() == 2)
            .map(|c| (c[0].as_i64().expect("x"), c[1].as_i64().expect("y")));
        let screen = case["screen"].as_str().unwrap_or("");
        let step = engine
            .advance(text(&case["flow"]), screen, cursor)
            .expect("advance");
        let result = json!({
            "current_prompt_id": step.current_prompt_id,
            "next_action": step.next_action,
            "done": step.done,
            "kv_data": step.kv_data,
        });
        assert_eq!(result, case["expected"], "{}", case["name"]);
    }
}

#[test]
fn differential_idle_cases() {
    for case in family("idle_cases") {
        let now = case["now"].as_f64().expect("now");
        let mut manager = BufferManager::with_clock(50, Arc::new(move || now)).expect("manager");
        for screen in case["screens"].as_array().expect("screens") {
            manager.add_screen(&object(screen));
        }
        let threshold = case["threshold"].as_f64().expect("threshold");
        let result = json!({"is_idle": manager.detect_idle_state(threshold)});
        assert_eq!(result, case["expected"], "{}", case["name"]);
    }
}

#[test]
fn differential_input_type_cases() {
    for case in family("input_type_cases") {
        let screen = text(&case["screen"]);
        let want = text(&case["expected"]);
        assert_eq!(auto_detect_input_type(screen), want, "{screen:?}");
    }
}

fn rules_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let skip = ["node_modules", ".git", ".venv", "__pycache__", "target"];
            if !skip.contains(&name.as_ref()) {
                rules_files(&entry.path(), out);
            }
        } else if name == "rules.json" {
            out.push(entry.path());
        }
    }
}

/// The repository holds no `rules.json` today, so finding none is expected.
#[test]
fn repository_rules_files_compile() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    rules_files(&root, &mut files);
    for path in files {
        let rs = RuleSet::from_json_file(&path).expect("load");
        let bad = check_ruleset_re2(&rs);
        assert_eq!(bad, Vec::<String>::new(), "{}", path.display());
    }
}
