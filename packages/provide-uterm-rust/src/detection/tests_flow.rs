// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `flow_test.go`.

use serde_json::json;

use super::flow::{candidate_prompt_ids, is_terminal, snapshot_for};
use super::*;

const LOGIN: &str = r#"{
    "version": "1.0", "game": "test",
    "prompts": [
        {"id": "login.name", "match": {"pattern": "Enter your name", "match_mode": "contains"},
         "input_type": "multi_key",
         "kv_extract": [{"field": "attempt", "regex": "Attempt\\s+(\\d+)", "type": "int"}]},
        {"id": "login.password", "match": {"pattern": "Enter password", "match_mode": "contains"},
         "negative_match": {"pattern": "Enter your name", "match_mode": "contains"},
         "input_type": "multi_key"},
        {"id": "main.command", "match": {"pattern": "Command [", "match_mode": "contains"},
         "input_type": "single_key"}
    ],
    "flows": [{"id": "login", "description": "login flow", "steps": [
        {"id": "send_name", "kind": "send_keys", "keys": "alice\r",
         "expects_prompt": "login.name", "gate_prompts": ["login.name"]},
        {"id": "send_password", "kind": "send_keys", "keys": "secret\r",
         "expects_prompt": "login.password", "gate_prompts": ["login.password"]},
        {"id": "done", "kind": "noop", "expects_prompt": "main.command",
         "gate_prompts": ["main.command"]}
    ]}]
}"#;

const NAME_STEP: &str = r#""expects_prompt": "login.name", "gate_prompts": ["login.name"]"#;

fn engine_from(rules: &str) -> FlowEngine {
    FlowEngine::new(&RuleSet::from_json(rules.as_bytes()).unwrap())
}

fn login() -> FlowEngine {
    engine_from(LOGIN)
}

fn modified(from: &str, to: &str) -> FlowEngine {
    assert!(LOGIN.contains(from), "{from}");
    engine_from(&LOGIN.replacen(from, to, 1))
}

type Summary = (Option<String>, Option<String>, bool);

fn advance(fe: &mut FlowEngine, flow: &str, screen: &str) -> Summary {
    let step = fe.advance(flow, screen, None).unwrap();
    assert_eq!(step.flow_id, flow);
    (step.current_prompt_id, step.next_action, step.done)
}

fn want(prompt: Option<&str>, keys: Option<&str>, done: bool) -> Summary {
    (prompt.map(str::to_owned), keys.map(str::to_owned), done)
}

#[test]
fn advances_login_flow() {
    let mut fe = login();
    let step = fe
        .advance("login", "Attempt 3\r\nEnter your name:", None)
        .unwrap();
    assert_eq!(step.kv_data["attempt"], 3);
    assert_eq!(step.next_action.as_deref(), Some("alice\r"));
    let name = want(Some("login.name"), Some("alice\r"), false);
    let command = want(Some("main.command"), None, true);
    for (screen, expected) in [
        ("Enter your name:", name.clone()),
        (
            "Enter password:",
            want(Some("login.password"), Some("secret\r"), false),
        ),
        ("Command [TL=00:00]:", command.clone()),
        ("Enter your name\r\nalice\r\nCommand [TL=00:00]:", command),
        ("Command [TL=00:00]:\r\nx\r\nEnter your name:", name),
        ("No prompt here", want(None, None, false)),
    ] {
        assert_eq!(advance(&mut fe, "login", screen), expected, "{screen:?}");
    }
    let idle = fe.advance("login", "nothing", None).unwrap();
    assert!(idle.kv_data.is_empty());
}

#[test]
fn unknown_flow_errors() {
    let err = login().advance("missing", "screen", None).unwrap_err();
    assert_eq!(err.to_string(), "unknown flow: missing");
}

#[test]
fn snapshots_and_explicit_cursor() {
    let s = snapshot_for("a\nb ", None);
    assert_eq!(s["cursor"], json!({"x": 0, "y": 1}));
    assert_eq!(s["has_trailing_space"], true);
    assert_eq!(s["cursor_at_end"], true);
    assert_eq!(s["screen_hash"].as_str().unwrap().len(), 64);
    let s = snapshot_for("xyz", Some((3, 7)));
    assert_eq!(s["cursor"], json!({"x": 3, "y": 7}));
    assert_eq!(s["has_trailing_space"], false);
    let step = login()
        .advance("login", "Enter your name:", Some((7, 8)))
        .unwrap();
    assert_eq!(step.current_prompt_id.as_deref(), Some("login.name"));
}

fn single_step(pattern: &str) -> FlowEngine {
    let rules = json!({"game": "test",
        "prompts": [{"id": "p", "match": {"pattern": pattern}}],
        "flows": [{"id": "f", "description": "x", "steps": [
            {"id": "s", "kind": "noop", "expects_prompt": "p", "gate_prompts": ["p"]}]}]});
    engine_from(&rules.to_string())
}

#[test]
fn end_anchored_prompt_with_trailing_blanks() {
    let mut fe = single_step(r"Command \[.*\Z");
    let got = advance(&mut fe, "f", "Command [TL=00:00]:\n\n");
    assert_eq!(got.0.as_deref(), Some("p"));
}

#[test]
fn match_position_ranking() {
    let mut fe = single_step(r"password[?:]\s*$");
    let screen = "What is your name?\nAlpha-Striker\nPassword? ********\n\n[Pause]";
    assert_eq!(fe.match_position(screen, "p"), (screen.len(), 0));

    let mut fe = login();
    for (screen, prompt, want) in [
        ("xx Command [TL]", "main.command", (12, -3)),
        ("Command [a]\nCommand [b]", "main.command", (21, -12)),
        ("no match", "main.command", (8, 0)),
        ("Enter your name", "login.name", (15, 0)),
        ("Enter your name", "login.name", (15, 0)),
        ("screen", "nope", (6, 0)),
    ] {
        assert_eq!(fe.match_position(screen, prompt), want, "{screen:?}");
    }
}

#[test]
fn terminal_and_candidate_rules() {
    let action = |kind: &str, keys: Option<&str>| ActionRule {
        kind: kind.into(),
        keys: keys.map(str::to_owned),
        ..ActionRule::default()
    };
    assert!(is_terminal(&action("noop", None), false));
    assert!(!is_terminal(&action("send_keys", Some("x")), true));
    assert!(!is_terminal(&action("send_keys", Some("x")), false));
    assert!(is_terminal(&action("send_keys", None), true));
    assert!(!is_terminal(&action("send_keys", None), false));

    let ids = |gates: &[&str], expects: Option<&str>| {
        candidate_prompt_ids(&ActionRule {
            gate_prompts: gates.iter().map(|s| (*s).to_owned()).collect(),
            expects_prompt: expects.map(str::to_owned),
            ..ActionRule::default()
        })
    };
    assert_eq!(ids(&["g"], Some("e")), ["g", "e"]);
    assert_eq!(ids(&["g"], Some("g")), ["g"]);
    assert_eq!(ids(&["g"], None), ["g"]);
    assert_eq!(ids(&[], None).len(), 0);
}

#[test]
fn gate_variants() {
    let screen = "Enter your name:";
    let mut fe = modified(r#""gate_prompts": ["login.name"]"#, r#""gate_prompts": []"#);
    let name = want(Some("login.name"), Some("alice\r"), false);
    assert_eq!(advance(&mut fe, "login", screen), name);
    for to in [
        r#""gate_prompts": ["missing.prompt"]"#,
        r#""gate_prompts": []"#,
    ] {
        let mut fe = modified(NAME_STEP, to);
        let idle = want(None, None, false);
        assert_eq!(advance(&mut fe, "login", screen), idle, "{to}");
    }
}

#[test]
fn non_sendable_and_terminal_waits() {
    let mut fe = modified(
        r#""id": "done", "kind": "noop""#,
        r#""id": "done", "kind": "wait""#,
    );
    let step = fe
        .advance("login", "Command [TL=00:00]:", Some((3, 4)))
        .unwrap();
    assert!(step.done && step.next_action.is_none());

    let mut fe = modified(
        r#""kind": "send_keys", "keys": "alice\r","#,
        r#""kind": "wait", "keys": "ignored","#,
    );
    let got = advance(&mut fe, "login", "Enter your name:");
    assert_eq!(got, want(Some("login.name"), None, false));
}

fn two_step(first: &str, second: &str) -> FlowEngine {
    let prompt = |id: &str, p: &str| json!({"id": id, "match": {"pattern": p}});
    let step = |id: &str, keys: &str, gate: &str| json!({"id": id, "kind": "send_keys", "keys": keys, "gate_prompts": [gate]});
    let rules = json!({"game": "test",
        "prompts": [prompt("p0", first), prompt("p1", second)],
        "flows": [{"id": "f", "description": "x",
            "steps": [step("s0", "0\r", "p0"), step("s1", "1\r", "p1")]}]});
    engine_from(&rules.to_string())
}

#[test]
fn ranking_between_steps() {
    let first = want(Some("p0"), Some("0\r"), false);
    // A tie keeps the earliest step.
    assert_eq!(advance(&mut two_step("DUP", "DUP"), "f", "DUP"), first);
    // Position, not step index, decides.
    let mut fe = two_step("ZZZ", "WWW");
    assert_eq!(advance(&mut fe, "f", "xxWWWxxxxZZZ"), first);
    let mut fe = two_step(r"Enter your password:\s*$", r"password[?:]\s*$");
    assert_eq!(advance(&mut fe, "f", "Enter your password: "), first);
}

#[test]
fn detectors_are_cached_per_prompt_set() {
    let mut fe = login();
    advance(&mut fe, "login", "Enter your name:");
    let address = |fe: &FlowEngine| {
        let mut all: Vec<(String, *const PromptDetector)> = fe
            .detector_cache
            .iter()
            .map(|(k, v)| (k.clone(), std::ptr::from_ref(v)))
            .collect();
        all.sort();
        all
    };
    let before = address(&fe);
    assert_eq!(before.len(), 3);
    advance(&mut fe, "login", "Enter your name:");
    advance(&mut fe, "login", "Enter password:");
    assert_eq!(address(&fe), before);

    let s = snapshot_for("x", None);
    assert!(fe.detect_prompt(&s, &[]).is_none());
    assert!(fe.detect_prompt(&s, &["nope".to_owned()]).is_none());
    assert!(!fe.detector_cache.contains_key("nope"));
}
