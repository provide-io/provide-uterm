// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;
use serde_json::{json, Map};

use super::*;
use crate::manager::commands;
use crate::manager::sandbox::is_valid_agent_id;
use crate::manager::{
    extract_self_report_agent_id, parse_agent_index, parse_worker_config, trim_to_latest_epoch,
    validate_config_path, SpawnBatchRequest,
};

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        ".{0,8}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(".{0,4}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

/// An object over the fields of the agent model, with arbitrary values.
fn agent_fields() -> impl Strategy<Value = Object> {
    let mut fields: Vec<String> = AgentStatus::new("").to_map().keys().cloned().collect();
    fields.extend(["credits", "reported_at", "last_manager_command_seq"].map(str::to_owned));
    prop::collection::btree_map(prop::sample::select(fields), json_value(), 0..12)
        .prop_map(|map| map.into_iter().collect())
}

#[derive(Debug, Clone)]
enum Command {
    Queue(String),
    Cancel,
    Acknowledge(i64),
    Discard,
}

fn a_command() -> impl Strategy<Value = Command> {
    prop_oneof![
        "[a-z_]{0,6}".prop_map(Command::Queue),
        Just(Command::Cancel),
        (-2..6_i64).prop_map(Command::Acknowledge),
        Just(Command::Discard),
    ]
}

/// A step an operator, a worker or the supervisor may take.
fn a_request() -> impl Strategy<Value = (&'static str, String, String)> {
    let id = prop::sample::select(vec!["agent_000", "agent_001", "agent_002", "bad id"]);
    let id = id.prop_map(|id| id.replace(' ', "%20"));
    let action = prop::sample::select(vec![
        ("POST", "/register"),
        ("POST", "/status"),
        ("POST", "/pause"),
        ("POST", "/resume"),
        ("POST", "/set-goal?goal=x"),
        ("POST", "/set-directive"),
        ("POST", "/cancel-command"),
        ("GET", "/events"),
        ("GET", "/status"),
        ("DELETE", ""),
    ]);
    let body = prop_oneof![
        agent_fields().prop_map(|b| Value::Object(b).to_string()),
        ".{0,12}",
    ];
    (id, action, body)
        .prop_map(|(id, (method, suffix), body)| (method, format!("/agent/{id}{suffix}"), body))
}

proptest! {
    #[test]
    fn a_config_is_valid_or_refused(fields in prop::collection::btree_map(
        prop::sample::select(vec![
            "host", "port", "max_agents", "log_level", "heartbeat_timeout_s", "save_interval_s",
            "worker_env_prefix", "cors_origins", "state_file", "auth_token_env_var", "other",
        ]),
        json_value(),
        0..4,
    )) {
        let text = json!(fields).to_string();
        if let Ok(config) = ManagerConfig::from_json(text.as_bytes()) {
            prop_assert!(config.validate().is_ok());
        }
    }

    #[test]
    fn config_text_never_panics(data in prop::collection::vec(any::<u8>(), 0..200)) {
        let _ = ManagerConfig::from_json(&data);
        let _ = parse_worker_config(&String::from_utf8_lossy(&data));
    }

    #[test]
    fn json_worker_configs_read_as_json(raw in prop::collection::btree_map("[a-z_]{1,8}", any::<i32>(), 0..5)) {
        let text = json!(raw).to_string();
        let (_, parsed) = parse_worker_config(&text).unwrap();
        prop_assert_eq!(Value::Object(parsed), json!(raw));
    }

    #[test]
    fn agent_records_survive_a_round_trip(fields in agent_fields()) {
        let once = AgentStatus::from_map(fields).to_map();
        let twice = AgentStatus::from_map(once.clone()).to_map();
        prop_assert_eq!(once, twice);
    }

    #[test]
    fn a_batch_read_is_within_bounds(body in prop::collection::btree_map(
        prop::sample::select(vec!["config_paths", "group_size", "group_delay", "name_style"]),
        prop_oneof![json_value(), prop::collection::vec("[a-z]{1,3}", 1..3).prop_map(Value::from)],
        0..5,
    )) {
        let body: Map<String, Value> = body.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        if let Ok(batch) = SpawnBatchRequest::from_map(&body) {
            prop_assert!(!batch.config_paths.is_empty() && batch.group_size > 0);
            prop_assert!((0.0..=86_400.0).contains(&batch.group_delay));
        }
    }

    #[test]
    fn the_command_queue_stays_consistent(steps in prop::collection::vec(a_command(), 0..60)) {
        let mut agent = AgentStatus::new("agent_001");
        for step in steps {
            match step {
                Command::Queue(kind) => {
                    let before = agent.pending_command_seq;
                    commands::queue(&mut agent, &kind, &Object::new(), 1.0);
                    prop_assert!(agent.pending_command_seq > before);
                }
                Command::Cancel => {
                    let had_one = commands::pending(&agent, 0).is_some();
                    let cancelled = commands::cancel(&mut agent, "x", 1.0);
                    prop_assert_eq!(cancelled.is_some(), had_one);
                }
                Command::Acknowledge(seq) => {
                    commands::acknowledge(&mut agent, seq, 1.0);
                    prop_assert!(seq <= 0 || agent.pending_command_seq != seq);
                }
                Command::Discard => commands::discard(&mut agent),
            }
            prop_assert!(agent.pending_command_seq >= 0);
            prop_assert_eq!(agent.pending_command_seq == 0, agent.pending_command_type.is_none());
            prop_assert!(agent.manager_command_history.len() <= commands::MAX_HISTORY);
        }
    }

    #[test]
    fn valid_ids_name_a_file_in_the_log_directory(id in ".{0,140}") {
        if is_valid_agent_id(&id) {
            let path = Path::new("logs").join(format!("{id}.log"));
            prop_assert_eq!(path.parent(), Some(Path::new("logs")));
            prop_assert_eq!(path.components().count(), 2);
        }
    }

    #[test]
    fn indexes_match_their_ids(index in 0..=999_999_999_u64, id in "agent_[0-9]{0,30}|.{0,12}") {
        prop_assert_eq!(parse_agent_index(&format!("agent_{index:03}")), Some(index));
        if let Some(index) = parse_agent_index(&id) {
            prop_assert!(index <= 999_999_999);
        }
    }

    #[test]
    fn accepted_paths_are_inside_the_sandbox(parts in prop::collection::vec(
        prop::sample::select(vec!["..", ".", "sub", "a.yaml", "out", "/", ""]), 0..7,
    )) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::os::unix::fs::symlink(dir.path(), root.join("out")).unwrap();
        let path = format!("{}/{}.yaml", root.display(), parts.join("/"));
        let root = root.to_str().unwrap();
        if let Ok(resolved) = validate_config_path(&path, root, &environment(&[])) {
            let real = std::fs::canonicalize(root).unwrap();
            prop_assert!(Path::new(&resolved).starts_with(real));
            prop_assert!(!resolved.contains("/../"));
        }
    }

    #[test]
    fn a_self_report_names_one_segment(path in "(/agent)?/[a-z/_%.]{0,12}(/status|/register)?") {
        if let Some(id) = extract_self_report_agent_id(&path, "POST") {
            prop_assert!(!id.is_empty() && !id.contains('/'));
        }
        prop_assert_eq!(extract_self_report_agent_id(&path, "GET"), None);
    }

    #[test]
    fn an_epoch_is_a_suffix(rows in prop::collection::vec((json_value(), json_value()), 0..12)) {
        let rows: Vec<Object> = rows
            .into_iter()
            .map(|(turns, agents)| {
                let row = json!({"total_turns": turns, "total_agents": agents});
                row.as_object().unwrap().clone()
            })
            .collect();
        let trimmed = trim_to_latest_epoch(rows.clone());
        prop_assert!(rows.ends_with(&trimmed));
        prop_assert_eq!(trimmed.is_empty(), rows.is_empty());
        prop_assert_eq!(trim_to_latest_epoch(trimmed.clone()), trimmed);
    }

    #[test]
    fn any_request_leaves_a_consistent_fleet(requests in prop::collection::vec(a_request(), 1..20)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let fixture = Fixture::with(|config, _| config.max_agents = 2);
            for (method, target, body) in requests {
                let (status, answer) = send(fixture.router(), method, &target, &body).await;
                assert!(status < 500 && answer.is_object(), "{status} {method} {target} {body}");
                let fleet = lock(&fixture.fleet);
                assert!(fleet.agents.len() <= 2);
                for (id, agent) in &fleet.agents {
                    assert_eq!(id, &agent.agent_id);
                    assert!(is_valid_agent_id(id));
                    assert_eq!(agent.config, None, "only an operator sets it");
                }
            }
        });
    }
}
