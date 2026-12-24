// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Property tests: no panic, determinism and round trips.

use proptest::prelude::*;
use serde_json::{json, Value};

use super::test_support::*;
use super::*;

/// Text dense in the characters that matter to a regex dialect.
const PATTERNISH: &str = r"[a-zA-Z0-9 \\\[\]\(\)\{\}\?\*\+\|\^\$\.\-&~<>,:=!sSdwbZpx]{0,40}";

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn arbitrary_patterns_never_panic(pattern in PATTERNISH, screen in any::<String>()) {
        let patterns = pats(&json!([{"id": "p", "regex": pattern, "negative_regex": pattern}]));
        let d = PromptDetector::new(patterns);
        let s = snap(&screen);
        prop_assert_eq!(d.detect_prompt(&s), d.detect_prompt(&s));
        let once = translate_py_regex(&pattern);
        prop_assert_eq!(translate_py_regex(&once), once);
    }

    #[test]
    fn arbitrary_snapshots_never_panic(
        screen in any::<String>(), at_end in scalar(), trailing in scalar(),
        x in scalar(), y in scalar(), at in scalar(),
    ) {
        let s = obj(json!({"screen": screen, "screen_hash": "h", "cursor_at_end": at_end,
            "has_trailing_space": trailing, "cursor": {"x": x, "y": y}, "captured_at": at}));
        let d = PromptDetector::new(pats(&json!([{"id": "p", "regex": "[>:]\\s*$"}])));
        prop_assert_eq!(d.prompt_fingerprint(&s), d.prompt_fingerprint(&s));
        let _ = d.detect_prompt(&s);
        let _ = BufferManager::new(4).unwrap().add_screen(&s);
        let _ = auto_detect_input_type(&screen);
    }

    #[test]
    fn escaped_text_matches_itself(text in any::<String>()) {
        prop_assume!(text.len() < 512);
        let re = compile_py_regex(&py_regex_escape(&text), "m").unwrap();
        prop_assert!(re.is_match(&text));
    }

    #[test]
    fn integers_round_trip_through_extraction(n in any::<i64>(), noise in "[a-z \n]{0,20}") {
        let screen = format!("{noise}N: {n}");
        let config = json!({"field": "n", "type": "int", "regex": r"N:\s*(-?\d+)"});
        let got = extract_kv(&screen, &config).unwrap();
        prop_assert_eq!(&got["n"], &json!(n));
    }

    #[test]
    fn rulesets_round_trip(game in any::<String>(), id in any::<String>(), pattern in any::<String>()) {
        let rules = json!({"game": game, "prompts": [{"id": id, "match": {"pattern": pattern}}]});
        let parsed = RuleSet::from_json(rules.to_string().as_bytes()).unwrap();
        let encoded = serde_json::to_vec(&parsed).unwrap();
        prop_assert_eq!(RuleSet::from_json(&encoded).unwrap(), parsed);
    }

    #[test]
    fn arbitrary_rule_bytes_never_panic(data in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = RuleSet::from_json(&data);
    }
}
