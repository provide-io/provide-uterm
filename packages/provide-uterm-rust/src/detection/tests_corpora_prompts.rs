// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared corpora of rules, prompts and flows.

use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use super::flow::snapshot_for;
use super::test_support::{obj, pats};
use super::*;

const RULES: &str = include_str!("../../../provide-uterm-ts/testdata/rules_golden.json");
const DETECTOR: &str = include_str!("../../../provide-uterm-ts/testdata/detector_golden.json");
const DETECTION: &str = include_str!("../../../provide-uterm-ts/testdata/detection_golden.json");
const FLOW: &str = include_str!("../../../provide-uterm-ts/testdata/flow_golden.json");
const ENGINE: &str = include_str!("../../../provide-uterm-ts/testdata/engine_golden.json");

fn read(corpus: &str) -> Value {
    serde_json::from_str(corpus).unwrap()
}

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap()
}

fn rules(value: &Value) -> Result<RuleSet, DetectionError> {
    RuleSet::from_json(value.to_string().as_bytes())
}

fn on(screen: &Value) -> Snapshot {
    obj(json!({"screen": screen, "screen_hash": "h"}))
}

#[test]
fn rules_are_read_as_the_reference_reads_them() {
    // Its dumps name the attribute, where the rules themselves have `validate`.
    let corpus = read(&RULES.replace("\"validate_rule\"", "\"validate\""));
    assert_eq!(corpus["default_flags"], RE_MULTILINE_IGNORECASE);
    for kind in ["full", "minimal"] {
        let rules = rules(&corpus[format!("{kind}_input")]).unwrap();
        assert_eq!(json!(rules), corpus[format!("{kind}_dump")]);
        let patterns = json!(rules.to_prompt_patterns());
        assert_eq!(patterns, corpus[format!("{kind}_patterns")]);
    }
    let empty = RuleSet::new("none");
    assert_eq!(json!(empty), corpus["empty_dump"]);
    assert_eq!(json!(empty.to_prompt_patterns()), corpus["empty_patterns"]);
    for row in rows(&corpus, "coerced", 3) {
        let rules = rules(&row["payload"]).unwrap();
        assert_eq!(json!(rules), row["dump"], "{}", row["name"]);
    }
    for row in rows(&corpus, "invalid", 26) {
        assert_eq!(row["error"], "ValidationError");
        assert!(rules(&row["payload"]).is_err(), "{}", row["name"]);
    }
    for row in rows(&corpus, "regex_modes", 8) {
        let rule = RegexRule {
            pattern: text(row, "pattern").to_owned(),
            flags: RE_MULTILINE_IGNORECASE,
            match_mode: text(row, "mode").to_owned(),
        };
        assert_eq!(json!(rule.to_regex()), row["regex"], "{}", row["name"]);
    }
}

#[test]
fn prompts_are_found_where_the_reference_finds_them() {
    let corpus = read(DETECTOR);
    let detector = PromptDetector::new(pats(&corpus["patterns"]));
    for row in rows(&corpus, "detect", 22) {
        let found = detector.detect_prompt_with_diagnostics(&obj(row["snapshot"].clone()));
        let got = json!([found.match_, found.regex_matched_but_failed]);
        assert_eq!(
            got,
            json!([row["match"], row["failures"]]),
            "{}",
            row["name"]
        );
    }
    for row in rows(&corpus, "negative", 17) {
        let detector = PromptDetector::new(pats(&row["patterns"]));
        let found = detector.detect_prompt_with_diagnostics(&on(&row["screen"]));
        let id = found.match_.map(|found| found.prompt_id);
        let got = json!([id.is_some(), id, found.regex_matched_but_failed]);
        let want = json!([row["matched"], row["prompt_id"], row["failures"]]);
        assert_eq!(got, want, "{}", row["name"]);
    }
    for row in rows(&corpus, "region", 36) {
        let mut snapshot = on(&row["screen"]);
        let cursor = json!({"x": 0, "y": row["cursor_y"]});
        snapshot.insert("cursor".to_owned(), cursor);
        let lines = usize::try_from(row["tail_lines"].as_i64().unwrap()).unwrap_or_default();
        let region = prompt_region(&snapshot, lines);
        let want = json!([row["region"], row["cursor_in_region"]]);
        assert_eq!(json!(region), want, "{}", row["name"]);
    }
    // Its `surrogate_fingerprint` is of half a character, which no text holds.
    for row in rows(&corpus, "fingerprints", 14) {
        let fingerprint = detector.prompt_fingerprint(&obj(row["snapshot"].clone()));
        assert_eq!(fingerprint, text(row, "fingerprint"), "{}", row["name"]);
    }

    let x = on(&json!("x"));
    let rich = &corpus["rich_pattern"];
    let detector = PromptDetector::new(vec![obj(rich["pattern"].clone())]);
    assert_eq!(json!(detector.detect_prompt(&x)), *rich);
    let detector = PromptDetector::new(pats(&json!([{"id": "d", "regex": "x"}])));
    let found = json!(detector.detect_prompt(&x));
    for (field, want) in corpus["defaults"].as_object().unwrap() {
        assert_eq!(found[field], *want, "{field}");
    }
    // The reference refuses an answer of this kind; here it is the default's.
    let odd = json!([{"id": "d", "regex": "x", "input_type": 7}]);
    let found = PromptDetector::new(pats(&odd)).detect_prompt(&x).unwrap();
    assert_eq!(found.input_type, corpus["defaults"]["input_type"]);
}

/// What the ids and regexes of the failures are. What is wrong with a regex,
/// each says in its own words.
fn failures(failures: &Value) -> Vec<Value> {
    let failures = failures.as_array().unwrap().iter();
    let failures = failures.map(|failure| {
        let regex = failure.get("regex").cloned();
        let error = regex.is_none().then(|| failure["error"].clone());
        json!([failure["id"], regex, error])
    });
    failures.collect()
}

#[test]
fn a_broken_rule_does_what_it_does_in_the_reference() {
    let corpus = read(DETECTOR);
    let want = &corpus["compile"];
    let good = json!({"id": "good", "regex": "Command"});
    let enter = |id: &str| obj(json!({"id": id, "regex": "Enter"}));
    let broken = json!([
        good,
        {"id": "bad", "regex": "unclosed ("},
        {"id": "missing", "input_type": "line"},
        {"regex": "[unclosed"},
    ]);
    let of = |patterns: Value| PromptDetector::new(pats(&patterns));
    let (screen, name) = (on(&corpus["screen"]), on(&json!("Enter your name: ")));
    let found = |detector: &PromptDetector, on: &Snapshot| json!(detector.detect_prompt(on));

    let lenient = of(broken.clone());
    assert_eq!(lenient.pattern_count(), want["lenient_pattern_count"]);
    let failed = failures(&json!(lenient.compile_failures()));
    assert_eq!(failed, failures(&want["lenient_failures"]));
    assert_eq!(found(&lenient, &screen), want["lenient_still_detects"]);

    // Up to the first word of what is wrong with a regex.
    let start = |error: &str| error.split("bad: ").next().unwrap().to_owned();
    let strict = PromptDetector::builder(pats(&broken)).strict(true).build();
    let refused = strict.err().unwrap().to_string();
    assert_eq!(start(&refused), start(text(want, "strict_error")));
    assert!(refused.contains("missing: Missing key: 'regex', unknown: "));

    let one = PromptDetector::builder(pats(&json!([good])));
    let mut survivor = one.strict(true).build().unwrap();
    let reloaded = survivor.reload_patterns(pats(&json!([{"id": "bad", "regex": "("}])));
    let refused = reloaded.unwrap_err().to_string();
    assert_eq!(start(&refused), start(text(want, "reload_error")));
    assert_eq!(survivor.pattern_count(), want["survivor_pattern_count"]);
    assert_eq!(found(&survivor, &screen), want["survivor_still_detects"]);

    let mut grown = of(json!([good]));
    grown.add_pattern(enter("second")).unwrap();
    assert_eq!(grown.pattern_count(), want["grown_count"]);
    assert_eq!(found(&grown, &name), want["grown_detects_new"]);
    assert_eq!(found(&grown, &screen), want["grown_detects_old"]);
    let mut ordered = of(json!([{"id": "first", "regex": "Command"}]));
    let appended = json!({"id": "appended", "regex": "Command \\["});
    ordered.add_pattern(obj(appended)).unwrap();
    assert_eq!(found(&ordered, &screen), want["ordered_detects"]);

    let mut twice = of(json!([{"id": "bad", "regex": "("}]));
    let again = pats(&json!([{"id": "bad2", "regex": "["}]));
    twice.reload_patterns(again).unwrap();
    let failed = failures(&json!(twice.compile_failures()));
    assert_eq!(failed, failures(&want["twice_failures"]));

    let mut replaced = of(json!([good]));
    replaced.reload_patterns(vec![enter("other")]).unwrap();
    assert_eq!(replaced.pattern_count(), want["replaced_count"]);
    assert_eq!(found(&replaced, &name), want["replaced_detects_new"]);
    assert_eq!(found(&replaced, &screen), want["replaced_detects_old"]);

    // The reference raises, even where it is to go on without a broken rule.
    // Here it is one more of them, and it matches nothing.
    assert!(want["python_non_string_regex_error"].is_string());
    let odd = of(json!([{"id": "numeric", "regex": 123}, good]));
    let failed = failures(&json!(odd.compile_failures()));
    assert_eq!(failed, [json!(["numeric", "123", null])]);
    assert_eq!(found(&odd, &screen)["prompt_id"], "good");
}

#[test]
fn what_is_asked_for_and_which_screens_are_kept() {
    let corpus = read(DETECTION);
    for row in rows(&corpus, "input_type", 32) {
        let kind = auto_detect_input_type(text(row, "screen"));
        assert_eq!(kind, row["type"], "{row}");
    }
    let hashes = |manager: &BufferManager, count| {
        let recent = manager.get_recent(count).into_iter();
        json!(recent.map(|kept| &kept.screen_hash).collect::<Vec<_>>())
    };
    for row in rows(&corpus, "buffers", 4) {
        let mut manager = BufferManager::new(3).unwrap();
        let snapshots = row["snapshots"].as_array().unwrap().iter();
        let kept = snapshots.map(|snapshot| {
            let kept = manager.add_screen(&obj(snapshot.clone()));
            let matched = Some(kept.matched_prompt_id).filter(|id| !id.is_empty());
            json!({
                "screen": kept.screen,
                "screen_hash": kept.screen_hash,
                "captured_at": kept.captured_at,
                "time_since_last_change": kept.time_since_last_change,
                "matched_prompt_id": matched,
            })
        });
        let kept: Vec<_> = kept.collect();
        assert_eq!(json!(kept), row["buffers"], "{}", row["name"]);
        assert_eq!(hashes(&manager, 2), row["recent_2"]);
        assert_eq!(hashes(&manager, 99), row["recent_all"]);
    }
    let mut manager = BufferManager::new(3).unwrap();
    for at in 0..5 {
        let hash = format!("h{at}");
        let snapshot = json!({"screen": at.to_string(), "screen_hash": hash, "captured_at": at});
        manager.add_screen(&obj(snapshot));
    }
    assert_eq!(hashes(&manager, 99), corpus["eviction"]["kept"]);
}

#[test]
fn a_flow_goes_on_as_in_the_reference() {
    let corpus = read(FLOW);
    let mut engine = FlowEngine::new(&rules(&corpus["rules"]).unwrap());
    for row in rows(&corpus, "cases", 39) {
        let cursor = row["cursor"].as_array().map(|cursor| {
            let [x, y] = [0, 1].map(|at| cursor[at].as_i64().unwrap());
            (x, y)
        });
        let step = engine.advance(text(row, "flow_id"), text(row, "screen"), cursor);
        let step = step.unwrap();
        let step = json!({
            "flow_id": step.flow_id,
            "current_prompt_id": step.current_prompt_id,
            "next_action": step.next_action,
            "done": step.done,
            "kv_data": step.kv_data,
        });
        assert_eq!(step, row["step"], "{}", row["name"]);
    }
    let unknown = engine.advance("nonexistent", "screen", None).unwrap_err();
    assert_eq!(unknown.to_string(), text(&corpus, "unknown_flow_error"));
    // Asked again for the same prompts, it compiles nothing again.
    assert_eq!(corpus["cached_same_object"], true);
    let compiled = engine.detector_cache.len();
    engine.advance("login", "Enter your name: ", None).unwrap();
    assert_eq!(engine.detector_cache.len(), compiled);
    let lines = "one\ntwo\n";
    let got = json!({
        "no_cursor": snapshot_for(lines, None),
        "with_cursor": snapshot_for(lines, Some((3, 1))),
        "trailing_space": snapshot_for("prompt: ", None),
        "no_trailing_space": snapshot_for("prompt:", None),
        "empty": snapshot_for("", None),
    });
    assert_eq!(got, corpus["snapshot"]);
}

fn detected(found: Option<PromptDetection>) -> Value {
    found.map_or(Value::Null, |found| {
        json!({
            "prompt_id": found.prompt_id,
            "input_type": found.input_type,
            "kv_data": found.kv_data,
            "is_idle": found.is_idle,
            "match_prompt_id": found.match_.map(|found| found.prompt_id),
        })
    })
}

#[test]
fn an_engine_concludes_what_the_reference_concludes() {
    let corpus = read(ENGINE);
    let [rules, others] = ["rules", "other_rules"].map(|key| corpus[key].to_string());
    let [command, login] = ["command_screen", "login_screen"].map(|key| on(&corpus[key]));
    let nothing = on(&json!("nothing"));
    let engine = || DetectionEngine::new(rules.as_str()).unwrap();
    let says = |engine: &mut DetectionEngine, on: &Snapshot| {
        let mut on = on.clone();
        on.insert("screen_hash".to_owned(), on["screen"].clone());
        detected(engine.sync_process_screen(&on))
    };
    assert_eq!(engine().pattern_count(), corpus["pattern_count"]);
    for row in rows(&corpus, "sync", 6) {
        let said = says(&mut engine(), &on(&row["screen"]));
        assert_eq!(said, row["detection"], "{}", row["name"]);
    }

    let mut one = engine();
    let mut moved = command.clone();
    moved.insert("cursor".to_owned(), json!({"x": 5, "y": 1}));
    for (at, screen) in [
        ("first", &command),
        ("again", &command),
        ("cursor_moved", &moved),
        ("screen_changed", &login),
        ("missed", &nothing),
        ("missed_again", &nothing),
    ] {
        assert_eq!(says(&mut one, screen), corpus["cache"][at], "{at}");
    }

    let mut switched = engine();
    let enabled = switched.enabled();
    let before = says(&mut switched, &command);
    switched.set_enabled(false);
    let off = says(&mut switched, &command);
    switched.set_enabled(true);
    let after = says(&mut switched, &command);
    let got = json!({
        "before": before, "while_off": off, "after": after, "default_enabled": enabled,
    });
    assert_eq!(got, corpus["disabled"]);

    let want = &corpus["reload"];
    let mut reloaded = engine();
    assert_eq!(says(&mut reloaded, &login), want["before"]);
    assert_eq!(reloaded.pattern_count(), want["before_count"]);
    reloaded.reload_rules(others.as_str()).unwrap();
    assert_eq!(says(&mut reloaded, &login), want["after"]);
    assert_eq!(says(&mut reloaded, &login), want["after_cached"]);
    assert_eq!(reloaded.pattern_count(), want["after_count"]);
    // Where the text breaks off, each says in its own words.
    let start = |error: &str| error.split(": ").next().unwrap().to_owned();
    let refused = reloaded.reload_rules("{not json").unwrap_err().to_string();
    assert_eq!(start(&refused), start(text(want, "failed_error")));
    assert_eq!(says(&mut reloaded, &login), want["survived"]);

    let named = DetectionEngine::builder().namespace("tw2002");
    let mut named = named.build(rules.as_str()).unwrap();
    let started = named.namespace().to_owned();
    named.set_namespace("other").unwrap();
    let given = |name: &str| Some(name.to_owned()).filter(|name| !name.is_empty());
    let got = json!({
        "started": started,
        "changed": named.namespace(),
        "default": given(engine().namespace()),
    });
    assert_eq!(got, corpus["namespace"]);
}

#[test]
fn an_engine_tells_its_hooks_what_the_reference_tells() {
    let corpus = read(ENGINE);
    let want = &corpus["asynchronous"];
    let rules = corpus["rules"].to_string();
    let command = on(&corpus["command_screen"]);
    let never_busy = DetectionEngine::builder().idle_threshold(0.0);
    let mut engine = never_busy.build(rules.as_str()).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    engine.add_hook(Box::new(|_, _, _, _| Err("hook exploded".into())));
    let told = Arc::clone(&calls);
    engine.add_hook(Box::new(move |_, found, _, is_idle| {
        let id = found.map(|found| found.prompt_id.clone());
        let call = json!({"prompt_id": id, "is_idle": is_idle});
        told.lock().unwrap().push(call);
        Ok(())
    }));
    let matched = detected(engine.process_screen(&command));
    assert_eq!(matched, want["matched"]);
    let mut other = on(&json!("nothing at all"));
    other.insert("screen_hash".to_owned(), json!("other"));
    assert_eq!(detected(engine.process_screen(&other)), want["unmatched"]);
    assert_eq!(json!(*calls.lock().unwrap()), want["hook_calls"]);
    let status = |engine: &DetectionEngine| Value::Object(engine.get_screen_saver_status());
    assert_eq!(status(&engine), want["saver_status_without_one"]);

    // Its place is a file, so nothing can be saved below it.
    let file = tempfile::NamedTempFile::new().unwrap();
    let below = file.path().join("screens");
    let saver = ScreenSaver::new(&below, "", true).unwrap();
    let saving = DetectionEngine::builder().screen_saver(saver);
    let mut saving = saving.build(rules.as_str()).unwrap();
    let survived = detected(saving.process_screen(&command));
    assert_eq!(survived, want["survived_a_failing_saver"]);
    let mut got = status(&saving);
    let mut want: Map<_, _> = obj(want["saver_status_with_one"].clone());
    want.remove("screens_dir");
    let directory = got.as_object_mut().unwrap().remove("screens_dir").unwrap();
    assert!(directory
        .as_str()
        .unwrap()
        .starts_with(below.to_str().unwrap()));
    assert_eq!(got, Value::Object(want));
}
