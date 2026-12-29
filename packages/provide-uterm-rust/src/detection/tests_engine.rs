// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `engine_test.go`, `integration_test.go` and `models_test.go`.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::test_support::*;
use super::*;

const SIMPLE: &str = r#"{"version":"1.0","game":"test","prompts":[
    {"id":"prompt.hello","match":{"pattern":"Hello there","match_mode":"contains"},
     "input_type":"single_key"}]}"#;

const KV: &str = r#"{"version":"1.0","game":"test","prompts":[
    {"id":"prompt.sector","match":{"pattern":"Sector\\s+\\d+\\s*:","match_mode":"regex"},
     "input_type":"single_key",
     "kv_extract":[
        {"field":"sector","regex":"Sector\\s+(\\d+)","type":"int"},
        {"field":"credits","regex":"Credits:\\s+([\\d,]+)","type":"int"}]}]}"#;

fn engine(rules: &str) -> DetectionEngine {
    DetectionEngine::new(rules).unwrap()
}

fn pinned() -> DetectionEngineBuilder {
    DetectionEngine::builder().clock(clock(1000.0))
}

fn contains_rules(prompts: &[(&str, &str)]) -> String {
    let prompts: Vec<Value> = prompts
        .iter()
        .map(|(id, p)| json!({"id": id, "match": {"pattern": p, "match_mode": "contains"}}))
        .collect();
    json!({"game": "t", "prompts": prompts}).to_string()
}

fn found(e: &mut DetectionEngine, screen: &str) -> Option<String> {
    e.sync_process_screen(&snap(screen)).map(|d| d.prompt_id)
}

#[test]
fn init_and_sync_process() {
    let mut e = engine(SIMPLE);
    assert!(e.pattern_count() == 1 && e.enabled());
    let empty = DetectionEngine::new(RuleSet::new("t")).unwrap();
    assert_eq!(empty.pattern_count(), 0);
    assert!(DetectionEngine::new("not json").is_err());

    let d = e.sync_process_screen(&snap("Hello there")).unwrap();
    assert_eq!(d.prompt_id, "prompt.hello");
    assert_eq!(d.match_.unwrap().prompt_id, "prompt.hello");
    assert!(d.kv_data.is_empty());
    assert_eq!(found(&mut e, "Goodbye"), None);

    e.set_enabled(false);
    assert_eq!(found(&mut e, "Hello there"), None);
    e.set_enabled(true);
    assert!(e.enabled());
}

#[test]
fn fingerprint_cache() {
    let mut e = engine(SIMPLE);
    assert_eq!(found(&mut e, "Hello there"), found(&mut e, "Hello there"));
    assert_eq!(found(&mut e, "Something else"), None);
    assert_eq!(found(&mut e, "Something else"), None);
}

#[test]
fn reload_is_transactional_and_clears_cache() {
    let mut e = engine(SIMPLE);
    assert!(found(&mut e, "Hello there").is_some());
    e.reload_rules(contains_rules(&[("p.a", "A"), ("p.b", "B")]))
        .unwrap();
    assert_eq!(e.pattern_count(), 2);
    assert!(e.reload_rules("invalid").is_err());
    assert_eq!(e.pattern_count(), 2);
    e.reload_rules(contains_rules(&[("p.bye", "Goodbye")]))
        .unwrap();
    assert_eq!(found(&mut e, "Hello there"), None);
    assert_eq!(found(&mut e, "Goodbye").as_deref(), Some("p.bye"));
}

#[test]
fn normalizer_detector_and_diagnostics() {
    let builder = DetectionEngine::builder().normalizer(str::to_uppercase);
    let mut e = builder.build(SIMPLE).unwrap();
    assert_eq!(e.detector().pattern_count(), 1);
    let diag = e.detect_with_diagnostics(&snap("Hello there"));
    assert_eq!(diag.match_.unwrap().prompt_id, "prompt.hello");
    e.reload_rules(SIMPLE).unwrap();
}

#[test]
fn kv_extraction_end_to_end() {
    let mut e = engine(KV);
    let screen = snap("Sector 42 : Credits: 15,000\nCommand prompt");
    let d = e.sync_process_screen(&screen).unwrap();
    assert_eq!(d.kv_data["sector"], 42);
    assert_eq!(d.kv_data["credits"], 15000);

    let mut e = engine(
        r#"{"game":"t","prompts":[{"id":"prompt.hello",
        "match":{"pattern":"Hello there","match_mode":"contains"},
        "kv_extract":[{"field":"score","regex":"Score:\\s*(\\d+)","type":"int"}]}]}"#,
    );
    let d = e.sync_process_screen(&snap("Hello there")).unwrap();
    assert!(d.kv_data.is_empty());
}

#[test]
fn process_screen_populates_result_and_runs_hooks() {
    let mut e = pinned().build(SIMPLE).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    e.add_hook(Box::new(|_, _, _, _| Err("boom".into())));
    e.add_hook(Box::new(move |_, d, _, _| {
        seen.lock().unwrap().push(d.map(|d| d.prompt_id.clone()));
        Ok(())
    }));
    assert_eq!(e.hook_count(), 2);

    let d = e.process_screen(&snap("Hello there")).unwrap();
    assert!(d.is_idle.is_some());
    assert_eq!(d.buffer.unwrap().matched_prompt_id, "prompt.hello");
    assert!(e.process_screen(&snap("Unrecognized screen")).is_none());
    let want = [Some("prompt.hello".to_owned()), None];
    assert_eq!(*calls.lock().unwrap(), want);
}

#[test]
fn screen_saver_integration_namespace_and_status() {
    let dir = tempfile::tempdir().unwrap();
    let saver = ScreenSaver::new(dir.path(), "game1", true).unwrap();
    let builder = pinned().screen_saver(saver).namespace("game1");
    let mut e = builder.build(SIMPLE).unwrap();
    e.process_screen(&snap("Hello there"));
    let status = e.get_screen_saver_status();
    assert_eq!(status["enabled"], true);
    assert_eq!(status["saved_count"], 1);
    assert_eq!(status["namespace"], "game1");

    e.screen_saver_mut()
        .unwrap()
        .set_writer(Box::new(|_, _| Err(std::io::Error::other("disk full"))));
    let d = e.process_screen(&snap("Hello there again")).unwrap();
    assert_eq!(d.prompt_id, "prompt.hello");

    e.set_namespace("new_game").unwrap();
    assert!(e.set_namespace("../up").is_err());
    assert_eq!(e.namespace(), "new_game");
    assert_eq!(e.screen_saver().unwrap().namespace(), "new_game");
    e.set_screen_saving(false);
    assert!(!e.screen_saver().unwrap().enabled());
    e.set_screen_saving(true);
    assert!(e.screen_saver().unwrap().enabled());

    let mut bare = engine(SIMPLE);
    bare.set_namespace("new_ns").unwrap();
    bare.set_screen_saving(true);
    assert_eq!(bare.namespace(), "new_ns");
    let status = Value::Object(bare.get_screen_saver_status());
    assert_eq!(status, json!({"enabled": false}));
}

#[test]
fn idle_debug_state_and_options() {
    let mut e = pinned().build(SIMPLE).unwrap();
    assert!(!e.is_idle());
    let state = e.debug_state();
    assert_eq!(state["screen_buffer"]["size"], 0);
    assert_eq!(state["screen_buffer"]["is_idle"], false);
    assert_eq!(
        state["screen_buffer"]["last_change_seconds_ago"],
        json!(0.0)
    );
    assert!(state["screen_saver"].is_null());
    e.process_screen(&snap("Hello there"));
    let state = e.debug_state();
    assert_eq!(state["screen_buffer"]["size"], 1);
    assert_eq!(state["screen_buffer"]["max_size"], 50);

    let dir = tempfile::tempdir().unwrap();
    let e = pinned()
        .screen_saver(ScreenSaver::new(dir.path(), "", true).unwrap())
        .buffer_size(2)
        .idle_threshold(5.0)
        .build(SIMPLE)
        .unwrap();
    let state = e.debug_state();
    assert!(!state["screen_saver"].is_null());
    assert_eq!(state["idle_threshold_s"], json!(5.0));
    assert_eq!(state["screen_buffer"]["max_size"], 2);
}

/// Go wires `screen.NormalizeTerminalText` here; the module is self-contained,
/// so an SGR-stripping stand-in exercises the same injection point.
#[test]
fn injected_normalizer_collapses_ansi_noise() {
    let sgr = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    let d = PromptDetector::builder(Vec::new())
        .normalizer(move |s| sgr.replace_all(s, "").into_owned())
        .build()
        .unwrap();
    assert_eq!(
        d.prompt_fingerprint(&snap("Enter your name:")),
        d.prompt_fingerprint(&snap("\x1b[1;31mEnter your name:\x1b[0m"))
    );
}

#[test]
fn reload_mid_session_and_first_match_wins() {
    let mut e = engine(&contains_rules(&[("p.a", "AAA")]));
    assert!(found(&mut e, "AAA").is_some() && found(&mut e, "BBB").is_none());
    e.reload_rules(contains_rules(&[("p.b", "BBB")])).unwrap();
    assert!(found(&mut e, "AAA").is_none() && found(&mut e, "BBB").is_some());

    let rules = contains_rules(&[("p.first", "Hello"), ("p.second", "Hello there")]);
    let mut e = engine(&rules);
    assert_eq!(found(&mut e, "Hello there").as_deref(), Some("p.first"));
}

#[test]
fn model_defaults() {
    let d = PromptDetection::default();
    assert!(d.match_.is_none() && d.is_idle.is_none() && d.buffer.is_none());
    assert!(PromptMatch::default().kv_extract.is_null());
    let diag = PromptDetectionDiagnostics::default();
    assert!(diag.match_.is_none() && diag.regex_matched_but_failed.is_empty());
    let json = serde_json::to_value(&d).unwrap();
    assert!(json.as_object().unwrap().contains_key("match"));
}
