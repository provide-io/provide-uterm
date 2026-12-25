// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fan-out against the corpora recorded from the Python reference.

#![cfg(test)]

use proptest::prelude::*;
use provide_uterm::fanout::{
    compute_divergence, similarity_ratio, FanOutGroup, FanOutResult, FanOutStore as _,
    InMemoryFanOutStore, SessionFanOutResult, MAX_GRANTS,
};
use serde_json::{json, Map, Value};

fn golden(name: &str) -> Value {
    let path = format!(
        "{}/../provide-uterm-ts/testdata/{name}_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn cases<'a>(golden: &'a Value, key: &str) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert!(!cases.is_empty(), "{key}");
    cases
}

fn strings(value: &Value) -> Vec<String> {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn ratios_match_difflib() {
    for case in cases(&golden("pydifflib"), "ratios") {
        let (a, b) = (case["a"].as_str().unwrap(), case["b"].as_str().unwrap());
        let got = similarity_ratio(a, b);
        let want = case["ratio"].as_f64().unwrap();
        assert_eq!(got.to_bits(), want.to_bits(), "{}", case["name"]);
    }
}

#[test]
fn divergence_matches_the_reference() {
    for case in cases(&golden("pydifflib"), "divergences") {
        let threshold = case["threshold"].as_f64().unwrap();
        let got = compute_divergence(&strings(&case["outputs"]), threshold);
        assert_eq!(json!(got), case["flags"], "{}", case["name"]);
    }
}

/// Go's `TestComputeDivergence`, itself from the reference's tests.
#[test]
fn divergence_cases() {
    let hello = "hello world";
    let shell = "shell output here";
    let cases: [(&[&str], f64, &[bool]); 9] = [
        (&[hello; 3], 0.9, &[false; 3]),
        (
            &[hello, hello, hello, "completely different text xyz"],
            0.9,
            &[false, false, false, true],
        ),
        (&[], 0.9, &[]),
        (&["only one"], 0.9, &[false]),
        (&["aaaa", "bbbb", "cccc", "dddd"], 0.99, &[true; 4]),
        (
            &["totally different", "nothing alike", "xyzzy foobar"],
            0.0,
            &[false; 3],
        ),
        (
            &[shell, shell, shell, ""],
            0.9,
            &[false, false, false, true],
        ),
        (
            &["aaa", "aab", "aac", "zzz"],
            0.5,
            &[false, false, false, true],
        ),
        (
            &["zzz", "aaa", "aab", "aac"],
            0.5,
            &[true, false, false, false],
        ),
    ];
    for (outputs, threshold, want) in cases {
        let outputs: Vec<String> = outputs.iter().map(|&o| o.to_owned()).collect();
        assert_eq!(
            compute_divergence(&outputs, threshold),
            want,
            "{outputs:?} {threshold}"
        );
    }
}

fn group(id: &str, creator: &str, grants: &[&str]) -> FanOutGroup {
    FanOutGroup {
        created_by: creator.to_owned(),
        grants: grants.iter().map(|&g| g.to_owned()).collect(),
        ..FanOutGroup::new(
            id,
            format!("group {id}"),
            vec!["w1".into(), "w2".into()],
            1000.0,
        )
    }
}

fn picked(value: &Value, keys: &Value) -> Value {
    let keys = keys.as_object().unwrap().keys();
    let pick: Map<String, Value> = keys.map(|k| (k.clone(), value[k].clone())).collect();
    Value::Object(pick)
}

#[test]
fn models_have_the_reference_fields_and_defaults() {
    let golden = golden("fanout");
    let keys = |value: &Value| json!(value.as_object().unwrap().keys().collect::<Vec<_>>());

    let group = serde_json::to_value(FanOutGroup::new("g1", "fleet", vec![], 1000.0)).unwrap();
    assert_eq!(keys(&group), golden["group_fields"]);
    let defaults = &golden["group_defaults"];
    assert_eq!(&picked(&group, defaults), defaults);

    let member = SessionFanOutResult {
        worker_id: "w1".into(),
        ok: true,
        output_delta: None,
        elapsed_ms: 1,
        divergent: false,
    };
    let result = FanOutResult {
        group_id: "g1".into(),
        send_id: "s1".into(),
        command: "uptime".into(),
        sent_at: 1000.0,
        results: vec![member],
        divergent_sessions: vec![],
        failed_sessions: vec![],
        error: None,
        approval_required: false,
        approval_id: None,
    };
    let result = Value::Object(result.to_payload());
    assert_eq!(keys(&result), golden["result_fields"]);
    assert_eq!(keys(&result["results"][0]), golden["session_result_fields"]);
    let defaults = &golden["result_defaults"];
    assert_eq!(&picked(&result, defaults), defaults);
}

#[test]
fn store_record_matches_the_reference() {
    let golden = &golden("fanout")["store"];
    let store = InMemoryFanOutStore::new();
    assert_eq!(
        json!(store.get("nope").is_none()),
        golden["missing_is_none"]
    );
    store.save(group("g1", "alice", &[]));
    store.save(group("g2", "bob", &["alice"]));
    store.save(group("g3", "bob", &[]));
    store.save(group("g4", "carol", &["dave", "alice"]));
    let seen = |who: &str| -> Value {
        let groups = store.list_for_principal(who);
        json!(groups.iter().map(|g| &g.group_id).collect::<Vec<_>>())
    };
    for who in ["alice", "bob", "carol", "dave", "stranger"] {
        assert_eq!(seen(who), golden[who], "{who}");
    }
    store.save(group("g1", "alice", &["zoe"]));
    assert_eq!(
        json!(store.get("g1").unwrap().grants),
        golden["replaced_grants"]
    );
    store.delete("g3");
    store.delete("g3");
    assert_eq!(seen("bob"), golden["bob_after_delete"]);
    assert_eq!(store.count(), 3);
}

#[test]
fn grants_are_the_creators_to_give_once_each_and_bounded() {
    let store = InMemoryFanOutStore::new();
    store.save(group("g1", "owner", &[]));
    assert!(!store.grant_access("g1", "x", "somebody"));
    assert!(!store.grant_access("missing", "x", "owner"));
    let threads = 4;
    std::thread::scope(|scope| {
        for t in 0..threads {
            let store = &store;
            scope.spawn(move || {
                for i in 0..MAX_GRANTS / threads {
                    assert!(store.grant_access("g1", &format!("m{t}-{i}"), "owner"));
                    let mut seen = store.list_for_principal("owner");
                    // A copy: the stored group keeps its own grants.
                    seen[0].grants.push("caller only".to_owned());
                }
            });
        }
    });
    let grants = store.get("g1").unwrap().grants;
    assert_eq!(grants.len(), MAX_GRANTS);
    assert!(!grants.contains(&"caller only".to_owned()));
    assert!(store.grant_access("g1", "m0-0", "owner"), "already granted");
    assert!(!store.grant_access("g1", "one more", "owner"));
}

proptest! {
    #[test]
    fn ratios_are_bounded_and_equal_texts_are_alike(a in "[ab\u{e9} ]{0,300}", b in "[ab\u{e9} ]{0,300}") {
        let ratio = similarity_ratio(&a, &b);
        prop_assert!((0.0..=1.0).contains(&ratio), "{ratio}");
        prop_assert!((similarity_ratio(&a, &a) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn every_output_gets_a_flag(outputs in prop::collection::vec(any::<String>(), 0..6), threshold in any::<f64>()) {
        prop_assert_eq!(compute_divergence(&outputs, threshold).len(), outputs.len());
    }
}
