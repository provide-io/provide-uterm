// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use proptest::prelude::*;

fn invalid(result: Result<(), TransportError>) -> &'static str {
    match result {
        Err(TransportError::InvalidParameter { name, .. }) => name,
        other => panic!("want InvalidParameter, got {other:?}"),
    }
}

#[test]
fn the_defaults_are_valid_and_match_the_reference() {
    let options = ConnectOptions::default();
    options.validate().unwrap();
    options.ws.validate().unwrap();
    assert_eq!((options.cols, options.rows), (80, 25));
    assert_eq!(options.term, "ANSI");
    assert_eq!(options.timeout, Duration::from_secs(30));
}

#[test]
fn out_of_range_common_options_are_refused() {
    type Change = fn(&mut ConnectOptions);
    let cases: [(&str, Change); 9] = [
        ("cols", |o| o.cols = 0),
        ("rows", |o| o.rows = 0),
        ("term", |o| o.term = String::new()),
        ("term", |o| o.term = "bad\u{ff}".to_owned()),
        ("term", |o| o.term = "a b".to_owned()),
        ("term", |o| o.term = "x".repeat(129)),
        ("timeout", |o| o.timeout = Duration::ZERO),
        ("timeout", |o| o.timeout = Duration::MAX),
        ("write_timeout", |o| o.write_timeout = Duration::ZERO),
    ];
    for (name, change) in cases {
        let mut options = ConnectOptions::default();
        change(&mut options);
        assert_eq!(invalid(options.validate()), name);
    }
}

#[test]
fn targets_are_checked() {
    for host in [
        "bbs.example.org",
        "127.0.0.1",
        "::1",
        "fe80::1%en0",
        "a_b-c",
        "bücher.example",
    ] {
        validate_target(host, 23).unwrap();
    }
    for host in ["", "a b", "a/b", "user@host", "host?x", "[::1]", "a\r\nb"] {
        assert_eq!(invalid(validate_target(host, 23)), "host", "{host:?}");
    }
    assert_eq!(invalid(validate_target(&"a".repeat(256), 23)), "host");
    assert_eq!(invalid(validate_target("h", 0)), "port");
    assert_eq!(invalid(validate_max_bytes(0)), "max_bytes");
}

#[test]
fn websocket_urls_are_checked() {
    let with = |url: &str| WsOptions {
        url: Some(url.to_owned()),
        ..WsOptions::default()
    };
    for url in ["ws://h", "wss://h:1/ws?x=1", "ws://[::1]:80/", ""] {
        with(url).validate().unwrap();
    }
    let long = format!("ws://h/{}", "a".repeat(MAX_URL_BYTES));
    for url in [
        "http://h",
        "h:1",
        "ws://",
        "wss://u:p@h/",
        "ws://a b",
        &long,
    ] {
        assert_eq!(invalid(with(url).validate()), "ws.url", "{url:?}");
    }
}

#[test]
fn an_ipv6_host_is_bracketed_in_the_url() {
    let options = WsOptions::default();
    assert_eq!(options.target_url("::1", 1), "wss://[::1]:1");
    assert!(!options.has_url());
}

#[test]
fn websocket_headers_are_checked() {
    let with = |name: &str, value: &str| WsOptions {
        headers: vec![(name.to_owned(), value.to_owned())],
        ..WsOptions::default()
    };
    with("X-Test", "v").validate().unwrap();
    let long = "a".repeat(MAX_HEADER_VALUE_BYTES + 1);
    for (name, value) in [
        ("", "v"),
        ("bad name", "v"),
        ("X", "a\r\nInjected: 1"),
        ("X", &long),
        ("Host", "other"),
        ("Sec-WebSocket-Key", "v"),
        ("Upgrade", "v"),
    ] {
        assert_eq!(
            invalid(with(name, value).validate()),
            "ws.headers",
            "{name:?}"
        );
    }
    let many = WsOptions {
        headers: vec![("X".to_owned(), "v".to_owned()); MAX_HEADERS + 1],
        ..WsOptions::default()
    };
    assert_eq!(invalid(many.validate()), "ws.headers");
}

#[test]
fn the_message_bound_has_bounds() {
    for max_message_bytes in [0, MAX_MESSAGE_BYTES_LIMIT + 1] {
        let options = WsOptions {
            max_message_bytes,
            ..WsOptions::default()
        };
        assert_eq!(invalid(options.validate()), "ws.max_message_bytes");
    }
}

fn ssh() -> SshOptions {
    SshOptions {
        user: "u".to_owned(),
        password: Some("pw".to_owned()),
        insecure_skip_host_key_verify: true,
        ..SshOptions::default()
    }
}

#[test]
fn ssh_options_are_checked() {
    type Change = fn(&mut SshOptions);
    ssh().validate().unwrap();
    let cases: [(&str, Change); 9] = [
        ("ssh.known_hosts_files", |o| {
            o.insecure_skip_host_key_verify = false;
        }),
        ("ssh.known_hosts_files", |o| {
            o.known_hosts_files = vec![PathBuf::new(); MAX_KNOWN_HOSTS_FILES + 1];
        }),
        ("ssh.user", |o| o.user = String::new()),
        ("ssh.user", |o| o.user = "a\nb".to_owned()),
        ("ssh.password", |o| o.password = None),
        ("ssh.password", |o| o.password = Some(String::new())),
        ("ssh.password", |o| {
            o.password = Some("x".repeat(MAX_CREDENTIAL_BYTES + 1));
        }),
        ("ssh.keys", |o| {
            o.keys = vec![SshKeyAuth {
                private_key_pem: vec![0; MAX_PRIVATE_KEY_BYTES + 1],
                passphrase: None,
            }];
        }),
        ("ssh.keys", |o| {
            o.keys = vec![SshKeyAuth::default(); MAX_PRIVATE_KEYS + 1];
        }),
    ];
    for (name, change) in cases {
        let mut options = ssh();
        change(&mut options);
        assert_eq!(invalid(options.validate()), name);
    }
}

#[test]
fn debug_output_shows_no_secret() {
    let options = ConnectOptions {
        ws: WsOptions {
            url: Some("wss://u:hunter2@h/p?token=hunter2#hunter2".to_owned()),
            headers: vec![("Authorization".to_owned(), "hunter2".to_owned())],
            ..WsOptions::default()
        },
        ssh: SshOptions {
            password: Some("hunter2".to_owned()),
            keys: vec![SshKeyAuth {
                private_key_pem: b"hunter2".to_vec(),
                passphrase: Some("hunter2".to_owned()),
            }],
            ..ssh()
        },
        ..ConnectOptions::default()
    };
    let shown = format!("{options:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("wss://h/p"), "{shown}");
    assert!(shown.contains("Authorization"), "{shown}");
}

#[test]
fn a_url_is_redacted_to_what_is_safe_to_log() {
    for (url, shown) in [
        ("wss://h:1", "wss://h:1"),
        ("wss://h/a/b?t=1", "wss://h/a/b"),
        ("wss://u:p@h?t", "wss://h"),
        ("nonsense?x", "nonsense"),
        ("", ""),
    ] {
        assert_eq!(redact_url(url), shown);
    }
}

proptest! {
    /// Nothing after the authority's host survives redaction but the path.
    #[test]
    fn redaction_never_leaks_the_query(path in "[a-z/]{0,8}", query in "[A-Z0-9@/?#:]{1,16}") {
        let url = format!("wss://host/{path}?{query}");
        prop_assert_eq!(redact_url(&url), format!("wss://host/{path}"));
    }

    /// Validation is total, and whatever it accepts can be dialed.
    #[test]
    fn url_validation_is_total(url in "\\PC{0,40}") {
        if validate_url(&url).is_ok() {
            let uri: Uri = url.parse().unwrap();
            prop_assert!(!uri.host().unwrap().is_empty());
        }
    }
}
