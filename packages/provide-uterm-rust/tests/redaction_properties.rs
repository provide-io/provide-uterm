// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the redactors.

use proptest::prelude::*;
use provide_uterm::redaction::{
    default_rules, is_sensitive_key, make_redactor, redact_structure, StreamRedactor,
    StructureOptions,
};
use serde_json::{json, Value};

fn value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ];
    leaf.prop_recursive(6, 64, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::from),
            prop::collection::btree_map("[a-z_]{0,8}", inner, 0..5)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn a_secret_never_survives(before in "[ -~\n]{0,40}", tail in "[0-9A-Z]{16}") {
        let secret = format!("AKIA{tail}");
        let redactor = StreamRedactor::new(&default_rules()).unwrap();
        let out = redactor.redact(&format!("{before} {secret} after"));
        prop_assert!(!out.contains(&secret), "{out}");
    }

    #[test]
    fn arbitrary_text_and_patterns_do_not_panic(text in any::<String>(), pattern in ".{0,24}") {
        let redactor = StreamRedactor::new(&default_rules()).unwrap();
        let _ = redactor.redact(&text);
        if let Ok(redact) = make_redactor(&[pattern]) {
            redact(&text);
        }
    }

    #[test]
    fn a_pattern_that_cannot_match_changes_nothing(text in any::<String>()) {
        let redact = make_redactor(&["(?!)"]).unwrap();
        prop_assert_eq!(redact(&text), text);
    }

    #[test]
    fn structures_keep_their_shape_and_are_stable(input in value(), key_aware: bool) {
        let options = StructureOptions { key_aware, max_depth: None };
        let mask = str::to_owned;
        let once = redact_structure(&input, &mask, options);
        prop_assert_eq!(redact_structure(&once, &mask, options), once.clone());
        let keys = |v: &Value| v.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>());
        prop_assert_eq!(keys(&once), keys(&input));
    }

    #[test]
    fn sensitive_keys_are_masked(key in ".{0,32}") {
        let input = json!({ key.clone(): "value" });
        let options = StructureOptions { key_aware: true, max_depth: None };
        let out = redact_structure(&input, &str::to_owned, options);
        let want = if is_sensitive_key(&key) { "[SECRET_REDACTED]" } else { "value" };
        prop_assert_eq!(out[&key].as_str(), Some(want));
    }
}
