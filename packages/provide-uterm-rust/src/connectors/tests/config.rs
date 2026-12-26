// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `registry_test.go`, and what a configuration may hold.

use proptest::prelude::*;
use serde_json::json;

use super::super::config::Config;
use super::super::remote::{ssh_options, SSH_KEYS};
use super::super::wsurl::{Credentials, WsUrl};
use super::super::{build, register, registered_types, ConnectorError};
use super::*;

fn built(kind: &str, value: &Value) -> Result<Box<dyn Connector>, ConnectorError> {
    build("s", "n", kind, &config(value))
}

fn refusal(kind: &str, value: &Value) -> String {
    match built(kind, value) {
        Ok(connector) => panic!("built {kind}: {}", connector.analysis()),
        Err(error) => error.to_string(),
    }
}

#[test]
fn every_type_is_built_by_name() {
    let mut want = vec!["ssh", "telnet", "websocket"];
    if cfg!(unix) {
        want.extend(["pty_capture", "shell"]);
    }
    let types = registered_types();
    assert!(types.is_sorted());
    assert!(want.iter().all(|name| types.iter().any(|t| t == name)));
    let mut configs = vec![
        ("telnet", json!({"host": "h", "port": 23})),
        ("telnet", json!({})),
        ("ssh", json!({"host": "h", "insecure_no_host_check": true})),
        ("websocket", json!({"url": "ws://127.0.0.1:8/x"})),
    ];
    if cfg!(unix) {
        configs.push(("shell", json!({})));
        configs.push(("pty_capture", json!({"socket_path": "/tmp/x.sock"})));
    }
    for (kind, value) in configs {
        let connector = built(kind, &value).unwrap_or_else(|e| panic!("{kind}: {e}"));
        let first = format!("[{kind} session analysis — worker: s]\n");
        assert!(connector.analysis().starts_with(&first));
        assert!(!connector.is_connected());
    }
}

#[test]
fn a_custom_type_is_built_and_listed() {
    let factory: super::super::Factory =
        Arc::new(|session_id, _, config| build(session_id, "custom", "telnet", config));
    register("custom-fake", factory);
    let connector = built("custom-fake", &json!({"port": 7})).expect("built");
    assert!(connector.analysis().contains("port: 7"));
    assert!(registered_types().contains(&"custom-fake".to_owned()));
}

#[test]
fn values_of_the_wrong_type_are_refused() {
    let known = json!({"insecure_no_host_check": true});
    for (kind, key, value) in [
        ("telnet", "host", json!(5)),
        ("telnet", "port", json!(0)),
        ("telnet", "port", json!(65536)),
        ("telnet", "port", json!(-1)),
        ("telnet", "port", json!(23.5)),
        ("telnet", "port", json!(true)),
        ("telnet", "port", json!("65536")),
        ("telnet", "port", json!("9".repeat(100))),
        ("telnet", "hub_overlay", json!("no")),
        ("telnet", "block_private_connector_targets", json!("false")),
        ("telnet", "input_mode", json!("shared")),
        ("telnet", "input_mode", json!(1)),
        ("ssh", "password", json!(["hunter2"])),
        ("ssh", "client_key", json!({"pem": "hunter2"})),
        ("ssh", "client_key_data", json!([1, 2])),
        ("ssh", "known_hosts", json!(false)),
        ("ssh", "username", json!("x".repeat(70_000))),
        ("websocket", "url", json!(7)),
        ("shell", "command", json!([1, 2])),
        ("shell", "command", json!({"a": 1})),
        ("shell", "cols", json!(2049)),
        ("shell", "rows", json!(0)),
        ("shell", "cols", json!("wide")),
    ] {
        if kind == "shell" && !cfg!(unix) {
            continue;
        }
        let mut value = json!({ key: value });
        if kind == "ssh" {
            let known = known.as_object().expect("an object").clone();
            value.as_object_mut().expect("an object").extend(known);
        }
        let refusal = refusal(kind, &value);
        assert!(!refusal.contains("hunter2"), "{refusal}");
        assert!(refusal.len() < 200, "{kind} {key}: {refusal}");
    }
}

#[test]
fn an_ssh_target_needs_a_way_to_be_verified() {
    let refused = refusal("ssh", &json!({"host": "h"}));
    assert!(refused.contains("known_hosts"));
    built(
        "ssh",
        &json!({"host": "h", "known_hosts": "/etc/ssh/known_hosts"}),
    )
    .expect("built");
    let by_path = json!({"insecure_no_host_check": true, "client_key_path": "/id"});
    assert!(refusal("ssh", &by_path).contains("not supported"));
    let many = json!({"known_hosts": "/k", "client_keys": vec![key(); 17]});
    assert!(refusal("ssh", &many).contains("more than 16 client keys"));
}

/// The corpus's own key, a throwaway.
fn key() -> String {
    let corpus = golden::corpus("sshconnector_golden.json");
    let mut cases = corpus["config_cases"].as_array().expect("cases").iter();
    let case = cases.find(|case| case["name"] == "a key").expect("a key");
    let key = case["config"]["client_key"].as_str();
    key.expect("a key").to_owned()
}

#[test]
fn an_ssh_key_is_never_read_from_a_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("id");
    std::fs::write(&path, key()).expect("write");
    for (name, value) in [
        ("client_key", json!(path)),
        ("client_key_data", json!(path)),
        ("client_keys", json!([key(), path])),
        ("client_key", json!("")),
    ] {
        let config = json!({"insecure_no_host_check": true, name: value});
        let want = format!("ssh connector_config.{name} must be private key material");
        assert_eq!(refusal("ssh", &config), want);
    }
}

/// Turning the check off does not turn it off for a host whose key is given.
#[test]
fn known_hosts_are_used_whatever_else_is_said() {
    for (config, unchecked) in [
        (json!({"insecure_no_host_check": true}), true),
        (
            json!({"insecure_no_host_check": true, "known_hosts": "/k"}),
            false,
        ),
        (json!({"known_hosts": "/k"}), false),
    ] {
        let config = super::config(&config);
        let config = Config::new("ssh", &config, &SSH_KEYS).expect("keys");
        let options = ssh_options("s", "h", &config).expect("options");
        assert_eq!(options.insecure_skip_host_key_verify, unchecked);
        assert_eq!(options.known_hosts_files.is_empty(), unchecked);
    }
}

#[cfg(unix)]
#[test]
fn arguments_are_a_list_or_one_string() {
    let value = config(&json!({"list": ["a", "b"], "one": "solo", "empty": "", "none": null}));
    let config = Config::new("t", &value, &["list", "one", "empty", "none"]).expect("keys");
    assert_eq!(config.argv("list").expect("argv"), ["a", "b"]);
    assert_eq!(config.argv("one").expect("argv"), ["solo"]);
    for key in ["empty", "none", "absent"] {
        assert!(config.argv(key).expect("argv").is_empty());
    }
}

#[test]
fn a_url_is_taken_apart() {
    let secret = "WSS://us%40er:p%3Aw@h:8443/s?token=hunter2#f"; // pragma: allowlist secret
    let url = WsUrl::parse(secret).expect("a url");
    assert_eq!(url.dial, "wss://h:8443/s?token=hunter2");
    assert_eq!(url.host, "h");
    assert_eq!(url.shown, "wss://***@h:8443/s?***#***");
    assert!(!format!("{url:?}").contains("hunter2"));
    // `us@er:p:w`
    assert!(url.credentials == Credentials::Basic("Basic dXNAZXI6cDp3".to_owned()));

    for (text, want) in [
        ("ws://h", "h"),
        ("ws://[::1]:1/x", "::1"),
        ("ws://h:?q", ""),
        ("ws:///path", ""),
        ("ws:h", ""),
        ("ws://%zz", ""),
        ("ws://h:0/", ""),
        ("ws://h:65536/", ""),
        ("ws://h:+1/", ""),
        ("ws://[::1/x", ""),
        ("ws://[h]/x", ""),
        ("ws://[::1]x/", ""),
        ("ws://h /", ""),
        ("ws://h/\r\nX: y", ""),
        ("ws://user@h/", "h"),
        ("ws://h?@", "h"),
    ] {
        let host = WsUrl::parse(text).map(|url| url.host).unwrap_or_default();
        assert_eq!(host, want, "{text:?}");
    }
    assert!(WsUrl::parse(&format!("ws://h/{}", "x".repeat(9000))).is_err());
}

/// Any JSON of a few levels.
fn anything() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "\\PC{0,12}".prop_map(Value::from),
        "wss?://\\PC{0,12}".prop_map(Value::from),
    ];
    leaf.prop_recursive(2, 8, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            proptest::collection::btree_map("[a-z]{1,4}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

const KEYS: [&str; 17] = [
    "host",
    "port",
    "url",
    "username",
    "password",
    "client_keys",
    "client_key",
    "client_key_data",
    "known_hosts",
    "insecure_no_host_check",
    "input_mode",
    "hub_overlay",
    "block_private_connector_targets",
    "command",
    "cols",
    "socket_path",
    "other",
];

proptest! {
    /// A configuration is a connector or an error, whatever it holds, and
    /// neither says the password.
    #[test]
    fn any_configuration_is_survived(
        kind in 0_usize..5,
        entries in proptest::collection::vec((0..KEYS.len(), anything()), 0..5),
    ) {
        let kind = ["telnet", "ssh", "websocket", "shell", "pty_capture"][kind];
        let mut config: Map<String, Value> = entries
            .into_iter()
            .map(|(key, value)| (KEYS[key].to_owned(), value))
            .collect();
        if kind == "ssh" {
            config.insert("password".into(), "hunter2".into());
        }
        let said = match build("s", "n", kind, &config) {
            Ok(connector) => connector.analysis(),
            Err(error) => format!("{error} {error:?}"),
        };
        prop_assert!(!said.contains("hunter2"));
    }

    /// What is dialed holds no credentials, and what is shown neither those
    /// nor the query.
    #[test]
    fn a_url_never_shows_its_secrets(
        user in "[a-z]{1,4}",
        password in "[a-z%/@:]{0,6}",
        path in "[a-z/]{0,6}",
        query in "[a-z=&]{1,6}",
        fragment in "[a-z?]{0,4}",
    ) {
        let text = format!(
            "wss://{user}SECRET:{password}@h.example/{path}?{query}SECRET#{fragment}SECRET"
        );
        if let Ok(url) = WsUrl::parse(&text) {
            prop_assert!(!url.shown.contains("SECRET"));
            let before_query = url.dial.split('?').next().expect("a part");
            prop_assert!(!before_query.contains("SECRET"));
        }
    }

    #[test]
    fn any_url_is_survived(text in "(wss?|WS)?:?/{0,2}\\PC{0,30}") {
        if let Ok(url) = WsUrl::parse(&text) {
            prop_assert!(!url.host.is_empty());
            // An `@` of the query, as in `ws://a?@`, says nothing about who it is.
            let dial: tokio_tungstenite::tungstenite::http::Uri = url.dial.parse().expect("a URL");
            prop_assert!(!dial.authority().expect("a host").as_str().contains('@'));
        }
    }
}
