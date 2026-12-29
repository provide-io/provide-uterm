// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::*;
use crate::session::BoxError;

/// Bindings over one map, which fail with `error` if it is set.
#[derive(Default)]
struct Fake {
    values: BTreeMap<String, String>,
    sessions: Vec<Map<String, Value>>,
    error: Option<&'static str>,
    nobody: bool,
    calls: Calls,
}

impl Fake {
    fn call<T>(&self, call: String, value: T) -> Result<T, BoxError> {
        self.calls.add(call);
        self.error.map_or(Ok(value), |error| Err(error.into()))
    }

    fn keys(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }
}

#[async_trait]
impl KvStore for Fake {
    async fn list(&self, prefix: &str) -> Result<Vec<String>, BoxError> {
        self.call(format!("list {prefix}"), self.keys())
    }
    async fn get(&self, key: &str) -> Result<Option<String>, BoxError> {
        self.call(format!("get {key}"), self.values.get(key).cloned())
    }
    async fn put(&self, key: &str, value: &str) -> Result<(), BoxError> {
        self.call(format!("put {key}={value}"), ())
    }
    async fn delete(&self, key: &str) -> Result<(), BoxError> {
        self.call(format!("delete {key}"), ())
    }
}

#[async_trait]
impl Storage for Fake {
    async fn list(&self) -> Result<Vec<String>, BoxError> {
        self.call("list".to_owned(), self.keys())
    }
    async fn get(&self, key: &str) -> Result<Option<String>, BoxError> {
        self.call(format!("get {key}"), self.values.get(key).cloned())
    }
}

#[async_trait]
impl SessionEnder for Fake {
    async fn end(&self, session_id: &str) -> Result<bool, BoxError> {
        self.call(format!("end {session_id}"), !self.nobody)
    }
}

#[async_trait]
impl SessionLister for Fake {
    async fn list(&self) -> Result<Vec<Map<String, Value>>, BoxError> {
        self.call("sessions".to_owned(), self.sessions.clone())
    }
}

/// An `env` with the registry, or without.
struct FakeEnv(Option<Arc<Fake>>, &'static [(&'static str, &'static str)]);

impl Env for FakeEnv {
    fn registry(&self) -> Option<Arc<dyn KvStore>> {
        let fake = self.0.clone()?;
        Some(fake)
    }
    fn attrs(&self) -> BTreeMap<String, String> {
        let attrs = self.1.iter();
        attrs
            .map(|&(name, kind)| (name.to_owned(), kind.to_owned()))
            .collect()
    }
}

/// A dispatcher with every binding over one fake.
fn bound(fake: Fake) -> (CommandDispatcher, Arc<Fake>) {
    let fake = Arc::new(fake);
    let context = ShellContext {
        env: Some(Arc::new(FakeEnv(Some(Arc::clone(&fake)), &[]))),
        storage: Some(fake.clone()),
        list_kv_sessions: Some(fake.clone()),
        end_session: Some(fake.clone()),
        ..ShellContext::default()
    };
    (CommandDispatcher::new(context), fake)
}

fn holding(values: &[(&str, &str)]) -> Fake {
    let values = values.iter();
    Fake {
        values: values
            .map(|&(key, value)| (key.to_owned(), value.to_owned()))
            .collect(),
        ..Fake::default()
    }
}

#[tokio::test]
async fn kv() {
    let (d, fake) = bound(holding(&[
        ("", ""),
        ("session:abc", "v1"),
        ("session:d", "v2"),
    ]));
    let cases = [
        (
            "kv list",
            "  \x1b[36msession:abc\x1b[0m\r\n  \x1b[36msession:d\x1b[0m\r\n".to_owned(),
            "list session:",
        ),
        (
            "KV Get  abc ",
            "\x1b[2msession:abc\x1b[0m\r\nv1\r\n".to_owned(),
            "get session:abc",
        ),
        (
            "kv get session:d",
            "\x1b[2msession:d\x1b[0m\r\nv2\r\n".to_owned(),
            "get session:d",
        ),
        (
            "kv get no",
            info_msg("key not found: session:no"),
            "get session:no",
        ),
        (
            "kv set k  a value",
            success_msg("set session:k"),
            "put session:k=a value",
        ),
        (
            "kv set session:k v",
            success_msg("set session:k"),
            "put session:k=v",
        ),
        (
            "kv delete k",
            success_msg("deleted session:k"),
            "delete session:k",
        ),
        (
            "kv delete session:k",
            success_msg("deleted session:k"),
            "delete session:k",
        ),
    ];
    for (line, want, call) in cases {
        assert_eq!(run(&d, line).await, want, "{line}");
        assert_eq!(fake.calls.take(), [call], "{line}");
    }
    for (line, usage) in [
        ("kv get", "kv get <key>"),
        ("kv set", "kv set <key> <value>"),
        ("kv set k", "kv set <key> <value>"),
        ("kv delete", "kv delete <key>"),
        (
            "kv",
            "kv list | kv get <key> | kv set <key> <value> | kv delete <key>",
        ),
        (
            "kv foo",
            "kv list | kv get <key> | kv set <key> <value> | kv delete <key>",
        ),
    ] {
        assert_eq!(run(&d, line).await, error_msg(&format!("usage: {usage}")));
    }
    assert_eq!(fake.calls.take().len(), 0);
}

#[tokio::test]
async fn storage() {
    let (d, _) = bound(holding(&[("", ""), ("key1", "myvalue")]));
    for (line, want) in [
        ("storage list", "  \x1b[36mkey1\x1b[0m\r\n".to_owned()),
        (
            "storage get key1",
            "\x1b[2mkey1\x1b[0m\r\nmyvalue\r\n".to_owned(),
        ),
        ("storage get no", info_msg("key not found: no")),
        ("storage get", error_msg("usage: storage get <key>")),
        (
            "storage",
            error_msg("usage: storage list | storage get <key>"),
        ),
    ] {
        assert_eq!(run(&d, line).await, want, "{line}");
    }
}

#[tokio::test]
async fn nothing_to_list() {
    for fake in [Fake::default(), holding(&[("", "")])] {
        let (d, _) = bound(fake);
        assert_eq!(run(&d, "kv list").await, info_msg("no keys found"));
        assert_eq!(
            run(&d, "storage list").await,
            info_msg("no storage keys found")
        );
        assert_eq!(run(&d, "sessions").await, info_msg("no sessions found"));
    }
}

#[tokio::test]
async fn sessions() {
    let entry = |value: Value| value.as_object().unwrap().clone();
    let (d, _) = bound(Fake {
        sessions: vec![
            entry(json!({"session_id": "s1", "lifecycle_state": "running",
                         "connector_type": "shell", "connected": true})),
            entry(json!({"session_id": 7, "lifecycle_state": null, "connected": 0})),
        ],
        ..Fake::default()
    });
    let table = run(&d, "sessions").await;
    let plain = table.replace(BOLD, "").replace(RESET, "");
    assert_eq!(
        plain,
        "  session_id  state    type   status\r\n  ----------  -------  -----  ------\r\n  \
         s1          running  shell  live  \r\n  7           None     ?      idle  \r\n"
    );
}

#[tokio::test]
async fn ending_a_session() {
    let longest = "s".repeat(200);
    for (nobody, want) in [
        (false, success_msg(&format!("ended {longest}"))),
        (true, error_msg(&format!("session not found: {longest}"))),
    ] {
        let (d, fake) = bound(Fake {
            nobody,
            ..Fake::default()
        });
        assert_eq!(run(&d, &format!("sessions kill {longest}")).await, want);
        assert_eq!(fake.calls.take(), [format!("end {longest}")]);
        for id in ["", "a/b", "a b", "a.b", &format!("{longest}s")] {
            let said = run(&d, &format!("sessions kill {id}")).await;
            assert_eq!(said, error_msg("usage: sessions kill <session_id>"), "{id}");
        }
        assert_eq!(fake.calls.take().len(), 0);
    }
}

/// The corpus has no rows for the storage.
#[tokio::test]
async fn what_the_storage_holds_is_shown_without_what_a_terminal_would_obey() {
    let (d, _) = bound(holding(&[("\x1b]0;k", "\u{9b}2J\u{e9}\x7f")]));
    assert_eq!(
        run(&d, "storage list").await,
        "  \x1b[36m\u{fffd}]0;k\x1b[0m\r\n"
    );
    let shown = run(&d, "storage get \x1b]0;k").await;
    assert!(
        shown.ends_with("\r\n\u{fffd}2J\u{e9}\u{fffd}\r\n"),
        "{shown:?}"
    );
}

#[tokio::test]
async fn failing_bindings() {
    let (d, _) = bound(Fake {
        error: Some("binding error"),
        ..Fake::default()
    });
    for line in [
        "kv list",
        "kv get k",
        "kv set k v",
        "kv delete k",
        "storage list",
        "storage get k",
        "sessions",
        "sessions kill s",
    ] {
        assert_eq!(run(&d, line).await, error_msg("binding error"), "{line}");
    }
}

#[tokio::test]
async fn missing_bindings() {
    let without = CommandDispatcher::default();
    let empty_env = CommandDispatcher::new(ShellContext {
        env: Some(Arc::new(FakeEnv(None, &[]))),
        ..ShellContext::default()
    });
    for d in [without, empty_env] {
        for (line, want) in [
            ("kv list", "SESSION_REGISTRY KV binding not available"),
            (
                "sessions kill s",
                "SESSION_RUNTIME DO binding not available",
            ),
            ("sessions", "list_kv_sessions not available in this context"),
            ("storage list", "storage not available in this context"),
        ] {
            assert_eq!(run(&d, line).await, error_msg(want), "{line}");
        }
    }
}

#[tokio::test]
async fn env() {
    let attrs: [(&[(&str, &str)], String); 2] = [
        (
            &[("KV", "object"), ("_hidden", "object")],
            heading("context") + &fmt_kv("KV", "object", 20),
        ),
        (&[("_hidden", "object")], info_msg("(empty context)")),
    ];
    for (attrs, want) in attrs {
        let d = CommandDispatcher::new(ShellContext {
            env: Some(Arc::new(FakeEnv(None, attrs))),
            ..ShellContext::default()
        });
        assert_eq!(run(&d, "env").await, want);
    }
}

/// Recorded from Python.
#[tokio::test]
async fn errors_quote_as_python_does() {
    let d = CommandDispatcher::default();
    assert_eq!(
        run(&d, "help it's").await,
        error_msg(r#"no help for "it's""#)
    );
    assert_eq!(
        run(&d, "it's").await,
        error_msg("unknown command: \"it's\" — type \x1b[1mhelp\x1b[0m")
    );
    // Python splits at a no-break space too.
    assert!(run(&d, "help \u{a0}kv").await.starts_with("kv list "));
}

/// The corpus has no entry with a number that JSON lacks, which the reference
/// writes and reads.
#[tokio::test]
async fn an_entry_is_shown_without_secrets_whatever_its_numbers() {
    let entry =
        r#"{"share_token": "two", "expires": Infinity, "id": 12345678901234567890, "at": 1.50}"#;
    let (d, _) = bound(holding(&[("session:t", entry)]));
    let shown = r#"{"expires":Infinity,"id":12345678901234567890,"at":1.5}"#;
    let want = format!("\x1b[2msession:t\x1b[0m\r\n{shown}\r\n");
    assert_eq!(run(&d, "kv get t").await, want);
}
