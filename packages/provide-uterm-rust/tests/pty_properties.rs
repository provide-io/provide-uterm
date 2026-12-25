// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the PTY parsers and policies over arbitrary input.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::sync::Arc;

use proptest::prelude::*;
use provide_uterm::pty::*;
use serde_json::{json, Value};

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(future)
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(any::<String>(), inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

/// Everybody exists, and has the uid as primary group.
struct Everybody;

impl UserDatabase for Everybody {
    fn by_name(&self, name: &str) -> io::Result<Option<UserRecord>> {
        Ok(self.by_uid(0)?.map(|user| UserRecord {
            name: name.into(),
            ..user
        }))
    }

    fn by_uid(&self, uid: u32) -> io::Result<Option<UserRecord>> {
        Ok(Some(UserRecord {
            uid,
            gid: uid,
            home: "/".into(),
            shell: "/bin/sh".into(),
            name: "x".into(),
        }))
    }
}

proptest! {
    /// Frames come out as they went in, whatever follows them.
    #[test]
    fn capture_frames_round_trip(
        frames in prop::collection::vec((any::<u8>(), prop::collection::vec(any::<u8>(), 0..64)), 0..16),
        partial in prop::collection::vec(any::<u8>(), 0..5),
    ) {
        let mut stream = Vec::new();
        for (channel, data) in &frames {
            stream.push(*channel);
            stream.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
            stream.extend(data);
        }
        stream.extend(partial);
        let queue = CaptureQueue::default();
        block_on(queue.ingest(stream.as_slice(), None));
        prop_assert_eq!(queue.len(), frames.len());
        for (channel, data) in frames {
            let frame = queue.try_pop().unwrap();
            prop_assert_eq!((frame.channel, frame.data), (channel, data));
        }
    }

    #[test]
    fn the_queue_keeps_to_its_limits(
        sizes in prop::collection::vec(0_usize..40, 0..60),
        max_frames in 0_usize..10,
        max_bytes in 0_usize..100,
    ) {
        let queue = CaptureQueue::with_limits(max_frames, max_bytes);
        for size in &sizes {
            queue.push(CaptureFrame { data: vec![0; *size], ..CaptureFrame::default() });
        }
        prop_assert!(queue.len() <= max_frames.max(1));
        let kept: Vec<_> = std::iter::from_fn(|| queue.try_pop()).map(|f| f.data.len()).collect();
        prop_assert!(kept.len() <= 1 || kept.iter().sum::<usize>() <= max_bytes);
        // What is kept is the newest.
        prop_assert!(sizes.ends_with(&kept));
        prop_assert_eq!(sizes.is_empty(), kept.is_empty());
    }

    #[test]
    fn geometry_is_four_bytes_in_range(payload in prop::collection::vec(any::<u8>(), 0..6)) {
        if let Some(size) = parse_geometry(&payload) {
            prop_assert!((1..=1000).contains(&size.cols()) && (1..=1000).contains(&size.rows()));
            let bytes = [size.cols().to_be_bytes(), size.rows().to_be_bytes()].concat();
            prop_assert_eq!(bytes, payload);
        }
    }

    #[test]
    fn any_line_parses_or_is_dropped(line in prop::collection::vec(any::<u8>(), 0..200)) {
        if let Some(event) = parse_event(&line) {
            prop_assert!(!event.username.is_empty());
        }
    }

    /// A notification of any shape is an event exactly when its kind is known
    /// and its username is truthy.
    #[test]
    fn events_have_a_kind_and_a_username(
        kind in prop::sample::select(vec!["open", "close", "Open", ""]),
        username in json_value(),
        rest in json_value(),
    ) {
        let line = json!({
            "event": kind, "username": username, "tty": rest, "pid": rest, "mode": rest,
            "capture_socket": rest, "ssh_auth_info": rest, "start_ticks": rest,
        });
        let event = parse_event(line.to_string().as_bytes());
        let falsy = matches!(&username, Value::Null | Value::Bool(false))
            || [json!(0), json!(0.0), json!(-0.0), json!(""), json!([]), json!({})].contains(&username);
        prop_assert_eq!(event.is_some(), matches!(kind, "open" | "close") && !falsy);
        if let (Some(event), Value::String(name)) = (event, username) {
            prop_assert_eq!(event.username, name);
        }
    }

    /// However a connection's bytes are divided into lines, the reader hands
    /// over the same events as parsing each line.
    #[test]
    fn a_connection_is_its_lines(
        lines in prop::collection::vec(
            prop_oneof![
                "[a-z]{1,8}".prop_map(|name| format!(r#"{{"event":"open","username":"{name}"}}"#)),
                "[^\n\r]{0,40}",
            ],
            0..12,
        ),
    ) {
        let want: Vec<_> = lines
            .iter()
            .filter_map(|line| parse_event(line.as_bytes()))
            .map(|event| event.username)
            .collect();
        let mut got = Vec::new();
        block_on(read_events(lines.join("\n").as_bytes(), |event| {
            got.push(event.username);
            std::future::ready(())
        }));
        prop_assert_eq!(got, want);
    }

    /// What passes is what a system call can be handed.
    #[test]
    fn accepted_names_are_clean(text in prop_oneof![any::<String>(), "[a-z/._\0 -]{0,12}"]) {
        if validate_command(&text).is_ok() {
            prop_assert!(text.starts_with('/') && !text.contains('\0'));
        }
        if validate_username(&text).is_ok() || validate_service_name(&text).is_ok() {
            prop_assert!(!text.is_empty() && !text.contains(['\0', '/', ' ', ':']));
        }
    }

    /// No spelling of a user reaches uid 0 or gid 0 without permission.
    #[test]
    fn root_is_never_resolved_by_accident(
        run_as in prop::option::of(prop_oneof![any::<String>(), "[-+]?[0-9_]{1,12}(:[-+]?[0-9_]{1,12})?"]),
        run_as_uid in prop::option::of(any::<u32>()),
        run_as_gid in prop::option::of(any::<u32>()),
        entry in prop::option::of("[0-9]{1,11}"),
    ) {
        let table: BTreeMap<_, _> = entry.into_iter().map(|spec| ("*".to_owned(), spec)).collect();
        let map = UidMap::with_database(table, false, Arc::new(Everybody));
        let opts = ResolveOpts { run_as, run_as_uid, run_as_gid };
        if let Ok(user) = map.resolve("app", &opts) {
            prop_assert!(user.uid != 0 && user.gid != 0);
            // To the kernel, "do not change this id".
            prop_assert!(user.uid != u32::MAX && user.gid != u32::MAX);
        }
    }
}

#[cfg(unix)]
proptest! {
    /// Any configuration is accepted or refused, and one accepted has a size.
    #[test]
    fn connector_configurations(
        key in prop::sample::select(vec![
            "command", "args", "username", "password", "run_as", "run_as_uid", "run_as_gid",
            "env", "inject", "cols", "rows", "input_mode", "socket_path", "socket_mode",
            "connect_timeout_s", "stdin_socket_path", "other",
        ]),
        value in json_value(),
    ) {
        for base in [json!({"command": "/bin/sh"}), json!({"socket_path": "/tmp/x.sock"})] {
            let Value::Object(mut config) = base else { continue };
            config.insert(key.into(), value.clone());
            if let Ok(connector) = PtyConnector::new("s", "d", config.clone()) {
                let snapshot = connector.snapshot();
                prop_assert!(snapshot["cols"].as_u64().unwrap() > 0);
            }
            if let Ok(connector) = CaptureConnector::new("s", "d", config) {
                prop_assert!(connector.size().rows() > 0);
            }
        }
    }
}
