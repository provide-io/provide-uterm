// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `rules_test.go`, `rules_edge_test.go`, `loader_test.go` and the
//! regex tests of `pyutil_test.go` / `realrules_test.go`.

use serde_json::{json, Value};

use super::*;

fn parse(json: &str) -> RuleSet {
    RuleSet::from_json(json.as_bytes()).unwrap()
}

#[test]
fn ruleset_defaults_and_required_fields() {
    let rs = parse(r#"{"game":"mygame"}"#);
    assert_eq!(rs, RuleSet::new("mygame"));
    assert_eq!(rs.version, "1.0");
    assert_eq!(rs.to_prompt_patterns().len(), 0);
    let bogus = r#"{"game":"g","prompts":[{"id":"p","match":{"pattern":"x","match_mode":"no"}}]}"#;
    for bad in [
        r#"{"version":"1.0","prompts":[]}"#,
        r#"{"game": 42}"#,
        "not json",
        r#"{"game":"g","prompts":[{"id": 42}]}"#,
        r#"{"game":"g","prompts":[{"id":"p"}]}"#,
        r#"{"game":"g","prompts":[{"id":"p","match":{"pattern":42}}]}"#,
        bogus,
    ] {
        assert!(RuleSet::from_json(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(serde_json::from_str::<ScreenConstraint>(r#"{"expect_cursor_at_end":"x"}"#).is_err());
    assert!(serde_json::from_str::<KVExtractRule>(r#"{"field":42}"#).is_err());
    assert!(serde_json::from_str::<TimingRule>(r#"{"min_wait_ms":"x"}"#).is_err());
    assert!(serde_json::from_str::<ActionRule>(r#"{"id":42}"#).is_err());
}

#[test]
fn regex_rule_modes_and_defaults() {
    let regex = |pattern: &str, mode: &str| {
        let rule = RegexRule {
            pattern: pattern.into(),
            flags: 0,
            match_mode: mode.into(),
        };
        rule.to_regex()
    };
    let got = regex(r"Sector\s+\d+", "regex");
    assert_eq!(got.unwrap(), r"Sector\s+\d+");
    let got = regex("Enter your name", "contains");
    assert_eq!(got.unwrap(), r"Enter\ your\ name");
    let got = regex("[Press ENTER]", "exact");
    assert_eq!(got.unwrap(), r"^\[Press\ ENTER\]$");
    assert_eq!(regex("x", "bogus"), None);

    for (json, flags) in [
        (r#"{"pattern":"x"}"#, RE_MULTILINE_IGNORECASE),
        (r#"{"pattern":"x","flags":2,"match_mode":"regex"}"#, 2),
    ] {
        let r: RegexRule = serde_json::from_str(json).unwrap();
        assert_eq!((r.match_mode.as_str(), r.flags), ("regex", flags));
    }
}

#[test]
fn prompt_patterns_round_trip_in_order() {
    let rs = parse(
        r#"{"game":"test","prompts":[
        {"id":"prompt.login","match":{"pattern":"Enter your name","match_mode":"contains"},
         "input_type":"multi_key"},
        {"id":"prompt.sector","match":{"pattern":"Sector\\s+\\d+"},"notes":"a helpful note",
         "kv_extract":[{"field":"credits","regex":"Credits:\\s*(\\d+)","type":"int"}]},
        {"id":"prompt.menu","match":{"pattern":"choose","match_mode":"contains"},
         "screen":{"expect_cursor_at_end":false},
         "negative_match":{"pattern":"do not show","match_mode":"contains"}}]}"#,
    );
    let p = rs.to_prompt_patterns();
    let ids: Vec<&Value> = p.iter().map(|p| &p["id"]).collect();
    assert_eq!(ids, ["prompt.login", "prompt.sector", "prompt.menu"]);
    assert_eq!(p[0]["regex"], r"Enter\ your\ name");
    assert_eq!(p[0]["auto_detected"], false);
    assert!(!p[0].contains_key("negative_regex") && !p[0].contains_key("kv_extract"));
    assert_eq!(p[1]["notes"], "a helpful note");
    let kv = &p[1]["kv_extract"][0];
    assert_eq!(kv["field"], "credits");
    assert_eq!(kv["regex"], r"Credits:\s*(\d+)");
    assert_eq!(kv["type"], "int");
    assert_eq!(p[2]["negative_regex"], r"do\ not\ show");
    assert_eq!(p[2]["expect_cursor_at_end"], false);
}

#[test]
fn prompt_and_kv_defaults() {
    let rs = parse(
        r#"{"game":"t","prompts":[{"id":"p","match":{"pattern":"x"},
        "kv_extract":[{"field":"f","regex":"(\\d+)","validate":{"min":0}}]}]}"#,
    );
    let p = &rs.prompts[0];
    let got = (p.kind.as_str(), p.input_type.as_str());
    assert_eq!(got, ("unknown", "multi_key"));
    assert_eq!(p.screen, ScreenConstraint::default());
    assert!(p.screen.expect_cursor_at_end);
    let k = &p.kv_extract[0];
    let got = (k.kind.as_str(), k.flags);
    assert_eq!(got, ("string", RE_MULTILINE_IGNORECASE));
    assert_eq!(k.validate.as_ref().unwrap()["min"], json!(0));

    for (json, kind, input) in [
        (
            r#"{"id":"p","kind":"menu","input_type":"single_key","match":{"pattern":"x"}}"#,
            "menu",
            "single_key",
        ),
        (
            r#"{"id":"p","match":{"pattern":"x"}}"#,
            "unknown",
            "multi_key",
        ),
    ] {
        let p: PromptRule = serde_json::from_str(json).unwrap();
        assert_eq!((p.kind.as_str(), p.input_type.as_str()), (kind, input));
    }
    let json = r#"{"field":"f","regex":"r","type":"","flags":8,"required":true}"#;
    let k: KVExtractRule = serde_json::from_str(json).unwrap();
    assert_eq!((k.kind.as_str(), k.flags, k.required), ("", 8, true));
    let sc: ScreenConstraint = serde_json::from_str(
        r#"{"expect_cursor_at_end":false,"cursor_row_min":1,"cursor_row_max":2,
        "cursor_col_min":3,"cursor_col_max":4}"#,
    )
    .unwrap();
    assert!(!sc.expect_cursor_at_end);
    let rows = (sc.cursor_row_min, sc.cursor_row_max);
    let cols = (sc.cursor_col_min, sc.cursor_col_max);
    assert_eq!((rows, cols), ((Some(1), Some(2)), (Some(3), Some(4))));
}

/// By `RuleSet.model_validate` of `Pydantic`.
#[test]
fn values_a_rule_may_be_written_with() {
    let prompt = |prompt: &str| {
        let rules = format!(
            r#"{{"game":"g","prompts":[{{"id":"p","match":{{"pattern":"x"}},{prompt}}}]}}"#
        );
        RuleSet::from_json(rules.as_bytes()).map(|mut rules| rules.prompts.remove(0))
    };
    let read = prompt(
        r#""screen":{"expect_cursor_at_end":"no","cursor_row_min":2.0,"cursor_col_max":true},
        "kv_extract":[{"field":"a","regex":"r","validate_rule":{"min":1},"required":1},
                      {"field":"b","regex":"r","validate_rule":{"min":1},"validate":null}],
        "notes":"first","notes":"last""#,
    );
    let read = read.unwrap();
    assert!(!read.screen.expect_cursor_at_end);
    let screen = read.screen;
    assert_eq!(
        (screen.cursor_row_min, screen.cursor_col_max),
        (Some(2), Some(1))
    );
    let [a, b] = [0, 1].map(|at| &read.kv_extract[at]);
    assert_eq!(json!([a.validate, a.required]), json!([{"min": 1}, true]));
    assert_eq!(b.validate, None);
    assert_eq!(read.notes.as_deref(), Some("last"));
    for refused in [
        r#""kind":"""#,
        r#""input_type":"""#,
        r#""screen":{"cursor_row_min":1.5}"#,
        r#""screen":{"expect_cursor_at_end":2}"#,
        r#""screen":null"#,
        r#""kv_extract":[["f","r"]]"#,
        r#""default_action":["s","wait"]"#,
        r#""default_action":{"id":"s","kind":""}"#,
        r#""negative_match":["x"]"#,
    ] {
        assert!(prompt(refused).is_err(), "{refused}");
    }
}

#[test]
fn timing_menus_and_metadata() {
    let rs = parse(
        r#"{"game":"g","version":"2.0","metadata":{"k":"v"},
        "menus":[{"id":"m","prompt_match":{"pattern":"x"},
                  "options":[{"key":"1","label":"One"}]}],
        "flows":[{"id":"f","description":"d","steps":[
            {"id":"s","kind":"send_keys"},
            {"id":"t","kind":"send_keys","keys":"x",
             "timing":{"max_wait_ms":10,"min_wait_ms":1,"retry_ms":2,
                       "require_stable_screen":false}}]}]}"#,
    );
    assert_eq!(rs.version, "2.0");
    assert_eq!(rs.metadata["k"], json!("v"));
    assert_eq!(rs.menus[0].options[0].label, "One");
    let steps = &rs.flows[0].steps;
    assert_eq!(steps[0].timing, TimingRule::default());
    let t = steps[0].timing;
    assert_eq!((t.max_wait_ms, t.retry_ms), (8000, 250));
    assert!(t.require_stable_screen && steps[0].keys.is_none());
    let t = steps[1].timing;
    assert_eq!((t.max_wait_ms, t.min_wait_ms, t.retry_ms), (10, 1, 2));
    assert!(!t.require_stable_screen);
    assert_eq!(steps[1].keys.as_deref(), Some("x"));
}

#[test]
fn loading_from_every_source() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("rules.json");
    std::fs::write(&good, r#"{"game":"filegame"}"#).unwrap();
    assert_eq!(load_ruleset(good.as_path()).unwrap().game, "filegame");
    let inline = load_ruleset(r#"{"game":"inline"}"#).unwrap();
    assert_eq!(inline.game, "inline");
    let passed = load_ruleset(RuleSet::new("passthrough")).unwrap();
    assert_eq!(passed.game, "passthrough");

    let err = |source: RuleSource| load_ruleset(source).unwrap_err().to_string();
    let missing = dir.path().join("nope.json");
    assert!(err(missing.clone().into()).starts_with("Rules file not found: "));
    for body in ["{not valid json", r#"{"version":"1.0","prompts":[]}"#] {
        std::fs::write(&good, body).unwrap();
        assert!(err(good.clone().into()).starts_with("Failed to load rules from "));
        assert!(err(body.into()).starts_with("Failed to parse rules: "));
    }
    assert!(RuleSet::from_json_file(&missing).is_err());
}

#[test]
fn escaping_and_translation() {
    for (input, want) in [
        ("Enter your name", r"Enter\ your\ name"),
        ("[Press ENTER]", r"\[Press\ ENTER\]"),
        ("a-b.c#d&e~f g", r"a\-b\.c\#d\&e\~f\ g"),
        ("plain", "plain"),
    ] {
        assert_eq!(py_regex_escape(input), want);
    }
    // Everything re.escape emits must compile and match its source.
    let all = "()[]{}?*+-|^$\\.&~# \t\n\r\u{b}\u{c}<>";
    let re = compile_py_regex(&py_regex_escape(all), "m").unwrap();
    assert!(re.is_match(all));

    for (input, want) in [
        (r"Command \[.*\Z", r"Command \[.*\z"),
        ("no anchor", "no anchor"),
        (r"x\\Z", r"x\\Z"),
        (r"\Zab\", r"\zab\"),
    ] {
        assert_eq!(translate_py_regex(input), want);
    }
}

#[test]
fn python_dialect_is_honoured() {
    // Each expectation is CPython `re.search(pattern, text)`.
    for (pattern, text, want) in [
        (r"a\sb", "a\u{1c}b", true),
        (r"a\Sb", "a\u{1c}b", false),
        (r"a[\s]b", "a\u{1f}b", true),
        (r"a[^\s]b", "a\u{1f}b", false),
        (r"a[\S]b", "axb", true),
        (r"\<x\>", "<x>", true),
        (r"^[[]$", "[", true),
        (r"^[]a]+$", "]a]", true),
        (r"^[^]a]$", "b", true),
        (r"^[a&&b]+$", "&ab", true),
        (r"^[a~~b]+$", "~ab", true),
        (r"^[+--]+$", "+,-", true),
        (r"^{more}$", "{more}", true),
        (r"^a{x$", "a{x", true),
        (r"^a{,2}$", "aa", true),
        (r"^a{,2}$", "aaa", false),
        (r"^a{2}b{1,}c{1,2}$", "aabbcc", true),
        (r"^\x{41}\p{L}$", "Ab", true),
        (r"\bcaf\w\b", "café", true),
    ] {
        let re = compile_py_regex(pattern, "").unwrap();
        assert_eq!(re.is_match(text), want, "{pattern} on {text:?}");
    }
}

#[test]
fn unsupported_constructs_are_named() {
    let err = compile_py_regex("foo(?=bar)", "m").unwrap_err();
    assert_eq!(err.pattern, "foo(?=bar)");
    assert!(std::error::Error::source(&err).is_some());
    assert!(err.to_string().contains("not RE2-compatible"));
    assert!(compile_py_regex(r"(a)\1", "m").is_err());
    assert!(compile_py_regex(r"x\Z", "m").is_ok());
    assert!(compile_py_regex("abc", "").is_ok());
}

#[test]
fn ruleset_compatibility_report() {
    let ok = parse(
        r#"{"game":"t","prompts":[
        {"id":"ok","match":{"pattern":"Command \\[.*\\Z"},
         "negative_match":{"pattern":"stardock","match_mode":"contains"},
         "kv_extract":[{"field":"n","regex":"N:\\s*(\\d+)","type":"int"}]},
        {"id":"contains_ok","match":{"pattern":"[Press ENTER]","match_mode":"contains"}}]}"#,
    );
    assert_eq!(check_ruleset_re2(&ok).len(), 0);
    let bad = parse(
        r#"{"game":"t","prompts":[{"id":"look","match":{"pattern":"foo(?=bar)"},
        "negative_match":{"pattern":"(a)\\1"},
        "kv_extract":[{"field":"x","regex":"(?<=y)z"}]}]}"#,
    );
    let report = check_ruleset_re2(&bad);
    assert_eq!(report.len(), 3, "{report:?}");
    assert!(report.iter().all(|line| line.contains("look")));
}
