// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the CPython-recorded shell corpora of the TypeScript port, in place.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use provide_uterm::shell::{
    error_msg, fmt_kv, fmt_table, heading, info_msg, success_msg, CommandDispatcher, CommandOutput,
    DurableObjects, Env, KvStore, ShellContext, BANNER, CLEAR_SCREEN, PROMPT,
};
use serde_json::Value;

fn corpus(name: &str) -> Value {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata/");
    serde_json::from_str(&fs::read_to_string(format!("{dir}{name}.json")).unwrap()).unwrap()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}

#[test]
fn output() {
    let golden = corpus("shelloutput_golden");
    assert_eq!(golden["banner"], BANNER);
    assert_eq!(golden["prompt"], PROMPT);
    assert_eq!(golden["clear_screen"], CLEAR_SCREEN);
    let messages = list(&golden, "messages");
    assert_eq!(messages.len(), 4);
    for case in messages {
        let input = text(case, "text");
        assert_eq!(error_msg(input), text(case, "error"));
        assert_eq!(info_msg(input), text(case, "info"));
        assert_eq!(success_msg(input), text(case, "success"));
        assert_eq!(heading(input), text(case, "heading"));
    }
    let kv = list(&golden, "kv");
    assert_eq!(kv.len(), 6);
    for case in kv {
        let width = usize::try_from(case["width"].as_u64().unwrap()).unwrap();
        let got = fmt_kv(text(case, "key"), text(case, "value"), width);
        assert_eq!(got, text(case, "line"), "{}", case["name"]);
    }
}

#[test]
fn tables() {
    let golden = corpus("shelloutput_golden");
    let tables = list(&golden, "tables");
    assert_eq!(tables.len(), 15);
    for case in tables {
        let rows: Vec<Vec<String>> = serde_json::from_value(case["rows"].clone()).unwrap();
        let headers: Option<Vec<String>> = serde_json::from_value(case["headers"].clone()).unwrap();
        let headers: Option<Vec<&str>> = headers
            .as_ref()
            .map(|headers| headers.iter().map(String::as_str).collect());
        let got = fmt_table(&rows, headers.as_deref());
        assert_eq!(got, text(case, "table"), "{}", case["name"]);
    }
}

async fn dispatch(dispatcher: &CommandDispatcher, line: &str, want: &Value, name: &Value) {
    let want: Vec<String> = serde_json::from_value(want.clone()).unwrap();
    let got = dispatcher.dispatch(line).await;
    assert_eq!(got, CommandOutput::Text(want), "{name}");
}

#[tokio::test]
async fn dispatcher() {
    let golden = corpus("dispatcher_golden");
    let dispatcher = CommandDispatcher::default();
    let help = text(&golden, "help");
    dispatch(
        &dispatcher,
        "help",
        &vec![format!("{help}{PROMPT}")].into(),
        &golden["prompt"],
    )
    .await;
    let commands = golden["command_help"].as_object().unwrap();
    assert_eq!(commands.len(), 12);
    for (command, help) in commands {
        let want = vec![format!("{}{PROMPT}", help.as_str().unwrap())];
        dispatch(&dispatcher, &format!("help {command}"), &want.into(), help).await;
    }
    let lines = list(&golden, "lines");
    assert_eq!(lines.len(), 18);
    for case in lines {
        dispatch(
            &dispatcher,
            text(case, "line"),
            &case["output"],
            &case["name"],
        )
        .await;
    }
}

/// The `env` the corpus was recorded with.
struct Bindings;

impl Env for Bindings {
    fn registry(&self) -> Option<Arc<dyn KvStore>> {
        None
    }
    fn runtime(&self) -> Option<Arc<dyn DurableObjects>> {
        None
    }
    fn attrs(&self) -> BTreeMap<String, String> {
        ["SESSIONS", "KV"]
            .map(|name| (name.to_owned(), "object".to_owned()))
            .into()
    }
}

#[tokio::test]
async fn env_command() {
    let golden = corpus("dispatcher_golden");
    let cases = list(&golden, "env");
    assert_eq!(cases.len(), 4);
    for case in cases {
        let mut context = ShellContext::default();
        for key in list(case, "keys").iter().map(|key| key.as_str().unwrap()) {
            if key == "env" {
                context.env = Some(Arc::new(Bindings));
            } else {
                context.values.insert(key.to_owned(), Value::Null);
            }
        }
        let dispatcher = CommandDispatcher::new(context);
        dispatch(&dispatcher, "env", &case["output"], &case["name"]).await;
    }
}
