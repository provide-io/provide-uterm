// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `reference_test.go`, `result_test.go` and `scenario_test.go`.

use std::path::Path;
use std::time::Duration;

use proptest::prelude::*;
use serde_json::{json, Value};

use super::reference::{resolve, Seen};
use super::result::StepFields;
use super::scenario::id_from_path;
use super::*;

fn step(value: &Value) -> Step {
    serde_json::from_value(value.clone()).expect("a step")
}

fn recorded(body: &str) -> Seen {
    let fields = StepFields::answered(200, true, body.as_bytes());
    Seen::from([("a".to_owned(), fields)])
}

fn resolved(text: &str, seen: &Seen) -> Result<String, String> {
    let mut step = step(&json!({"id": "b", "keys": text}));
    resolve(&mut step, seen)?;
    Ok(step.keys.expect("still there"))
}

#[test]
fn a_reference_reads_what_a_step_recorded() {
    let mut seen =
        recorded(r#"{"id":"abc","n":7,"f":7.0,"items":[{"id":"first"}],"none":null,"o":{"k":1}}"#);
    seen.insert("gone".to_owned(), StepFields::failed("refused"));
    for (reference, want) in [
        ("${a.body.id}", "abc"),
        ("${a.body.n}", "7"),
        ("${a.body.f}", "7.0"),
        ("${a.body.items.0.id}", "first"),
        ("${a.body.none}", "null"),
        ("${a.body.o}", r#"{"k":1}"#),
        ("${a.status}", "200"),
        ("${a.ok}", "true"),
        ("${a.error}", "null"),
        // No answer is a thing to read, too.
        ("${gone.status}", "null"),
        ("${gone.error}", "refused"),
        ("${gone.ok}", "false"),
    ] {
        assert_eq!(resolved(reference, &seen).as_deref(), Ok(want));
    }
}

#[test]
fn only_a_whole_field_is_a_reference() {
    let seen = recorded(r#"{"id":"abc"}"#);
    for text in [
        "a${a.body.id}b",
        "${a.body.id} ",
        " ${a.body.id}",
        "${a.body.id}\n",
        "${a}",
        "${A.body.id}",
        "$a.body.id",
        "{a.body.id}",
        "${a.body.id",
        "\\${a.body.id}",
        "${a.body.id}${a.body.id}",
        "",
    ] {
        assert_eq!(resolved(text, &seen).as_deref(), Ok(text));
    }
}

#[test]
fn a_reference_that_leads_nowhere_is_an_error() {
    let seen = recorded(r#"{"id":"abc","items":[{"id":"first"}]}"#);
    let error = resolved("${nope.body.id}", &seen).expect_err("nowhere");
    assert!(error.contains(r#"names step "nope", which has not run"#));
    for text in [
        "${a.nosuchfield}",
        "${a.body.missing}",
        "${a.body.items.9}",
        "${a.body.items.first}",
        "${a.body.id.deeper}",
        "${a.body..id}",
        "${a..}",
    ] {
        let error = resolved(text, &seen).expect_err(text);
        assert!(error.contains("is not there"), "{error}");
    }
}

#[test]
fn every_argument_may_be_a_reference() {
    let names = [
        "auth",
        "path",
        "session_id",
        "worker_id",
        "hijack_id",
        "owner",
        "keys",
        "input_mode",
    ];
    let values = names.map(|name| (name.to_owned(), Value::from(format!("the {name}"))));
    let body = Value::Object(values.into_iter().collect());
    let seen = recorded(&body.to_string());
    let mut written = json!({"id": "${a.body.auth}", "action": "x"});
    for name in names {
        written[name] = format!("${{a.body.{name}}}").into();
    }
    let mut step = step(&written);
    resolve(&mut step, &seen).expect("resolved");
    assert_eq!(step.id, "${a.body.auth}", "a step keeps its name");
    let texts = [
        step.auth,
        step.path,
        step.session_id,
        step.worker_id,
        step.hijack_id,
        step.owner,
        step.keys,
        step.input_mode,
    ];
    for (text, name) in texts.into_iter().zip(names) {
        assert_eq!(text, Some(format!("the {name}")));
    }
}

#[test]
fn a_body_is_put_in_as_json() {
    let seen = recorded(r#"{"nested":{"k":1}}"#);
    for (body, want) in [
        (json!("${a.body.nested}"), json!({"k": 1})),
        (json!({"a": 1}), json!({"a": 1})),
        (json!("plain"), json!("plain")),
        (json!("a${a.body.nested}b"), json!("a${a.body.nested}b")),
        (Value::Null, Value::Null),
    ] {
        let mut step = step(&json!({"id": "b", "body": body}));
        resolve(&mut step, &seen).expect("resolved");
        assert_eq!(step.body, Some(want));
    }
    let mut bad = step(&json!({"id": "b", "body": "${a.body.missing}"}));
    assert!(resolve(&mut bad, &seen).is_err());
}

#[test]
fn a_body_is_all_json_or_none() {
    for (raw, want) in [
        (r#"{"a":1}"#, json!({"a": 1})),
        ("null", Value::Null),
        ("404 page not found\n", NON_JSON_BODY.into()),
        ("{} trailing", NON_JSON_BODY.into()),
        ("", NON_JSON_BODY.into()),
    ] {
        let fields = StepFields::answered(200, true, raw.as_bytes());
        assert_eq!(fields.body, want, "{raw}");
    }
    let whole = StepFields::answered(200, true, b"[7, 7.0]").body;
    assert_eq!(whole.to_string(), "[7,7.0]", "a number stays as it is");
}

#[test]
fn a_report_has_every_field_in_order() {
    let mut report = ScenarioResult::completed("010_t");
    let text = serde_json::to_string(&report).expect("json");
    assert_eq!(
        text,
        r#"{"scenario_id":"010_t","language":"rust","role":"client","status":"completed","capabilities":["hijack.rest","sessions.rest","http.raw","auth.dev_token","status.observed","fanout.rest.strict"],"steps":[],"error":null}"#
    );
    report.steps.push(StepResult {
        id: "x".to_owned(),
        fields: StepFields::failed("no"),
    });
    let steps = serde_json::to_string(&report.steps).expect("json");
    assert_eq!(
        steps,
        r#"[{"id":"x","fields":{"status":null,"ok":false,"body":null,"error":"no"}}]"#
    );
}

#[test]
fn what_is_not_a_scenario_is_refused() {
    for (text, want) in [
        ("{", "not valid JSON"),
        ("[]", "not valid JSON"),
        (r#"{"steps":[{"id":"a"}]}"#, "no id"),
        (r#"{"id":"  ","steps":[{"id":"a"}]}"#, "no id"),
        (r#"{"id":"x"}"#, "no steps"),
        (r#"{"id":"x","steps":[]}"#, "no steps"),
        (
            r#"{"id":"x","steps":[{"id":"a","repeat":201}]}"#,
            "step a is repeated",
        ),
        (
            r#"{"id":"x","steps":[{"id":"a","repeat":-1}]}"#,
            "not valid JSON",
        ),
    ] {
        let error = Scenario::parse(text.as_bytes()).expect_err(text);
        assert!(error.to_string().contains(want), "{text}: {error}");
    }
    let dir = tempfile::tempdir().expect("a directory");
    assert!(matches!(
        Scenario::load(&dir.path().join("none")),
        Err(ScenarioError::Read(_))
    ));
    let big = dir.path().join("big");
    let size = usize::try_from(MAX_SCENARIO_BYTES).expect("small") + 1;
    std::fs::write(&big, " ".repeat(size)).expect("written");
    assert!(matches!(Scenario::load(&big), Err(ScenarioError::TooLarge)));
}

#[test]
fn a_scenario_has_its_time_and_needs() {
    let scenario = |more: &str| {
        let text = format!(r#"{{"id":"x","steps":[{{"id":"a"}}],"expect":[1]{more}}}"#);
        Scenario::parse(text.as_bytes()).expect("a scenario")
    };
    assert_eq!(scenario("").timeout(), Duration::from_secs(15));
    let zero = scenario(r#","timeout_ms":0"#);
    assert_eq!(zero.timeout(), Duration::from_secs(15));
    let short = scenario(r#","timeout_ms":20"#);
    assert_eq!(short.timeout(), Duration::from_millis(20));
    let needy = scenario(r#","requires":["b","hijack.rest","a"]"#);
    assert_eq!(needy.missing(&CAPABILITIES), ["b", "a"]);
}

#[test]
fn a_scenario_is_called_after_its_file() {
    for (path, want) in [
        ("/x/010_health.json", "010_health"),
        ("plain", "plain"),
        ("a.b.json", "a.b"),
        ("/", ""),
        ("", ""),
    ] {
        assert_eq!(id_from_path(Path::new(path)), want);
    }
}

/// Every scenario of the matrix, as it is.
#[test]
fn the_committed_scenarios_are_read() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../conformance/live/scenarios"
    );
    let mut read = 0;
    for entry in std::fs::read_dir(dir).expect("scenarios") {
        let path = entry.expect("an entry").path();
        let scenario = Scenario::load(&path).expect("a scenario");
        assert_eq!(scenario.id, id_from_path(&path));
        assert!(scenario.missing(&CAPABILITIES).is_empty(), "{path:?}");
        assert!(scenario.timeout() > serve::READY_TIMEOUT, "{path:?}");
        read += 1;
    }
    assert!(read >= 10, "{read}");
}

proptest! {
    #[test]
    fn no_scenario_and_no_reference_panics(data in any::<Vec<u8>>(), text in "[$\\{\\}a-c.0-9]{0,20}") {
        let _ = Scenario::parse(&data);
        let seen = recorded(r#"{"a":[1,{"b":"c"}]}"#);
        if let Ok(value) = resolved(&text, &seen) {
            let reference = text.starts_with("${");
            prop_assert!(value == text || reference);
        }
    }
}
