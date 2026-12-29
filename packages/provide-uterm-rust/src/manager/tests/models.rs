// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::{json, Value};

use super::*;
use crate::manager::commands;
use crate::manager::models::{as_float, as_int, integer, rows};
use crate::manager::{decode_json_map, InvalidBatch, SpawnBatchRequest, SwarmStatus};

fn map(value: Value) -> Object {
    let Value::Object(map) = value else {
        panic!("not an object: {value}")
    };
    map
}

#[test]
fn a_new_agent_has_the_reference_shape() {
    let agent = Value::Object(AgentStatus::new("agent_001").to_map());
    assert_eq!(
        agent,
        json!({
            "agent_id": "agent_001", "session_id": null, "state": "unknown", "pid": null,
            "config": null, "started_at": null, "stopped_at": null, "completed_at": null,
            "last_update_time": 0.0, "error_message": null, "error_type": null,
            "error_timestamp": null, "exit_reason": null, "last_action": null,
            "last_action_time": null, "status_reported_at": null, "recent_actions": [],
            "is_hijacked": false, "hijacked_by": null, "hijacked_at": null, "paused": false,
            "respawned_from": null, "pending_command_seq": 0, "pending_command_type": null,
            "pending_command_payload": {}, "manager_command_history": [],
        })
    );
}

#[test]
fn unknown_fields_are_kept_and_nulls_default() {
    let agent = AgentStatus::from_map(map(json!({
        "agent_id": "agent_002", "state": "running", "credits": 1234.0,
        "recent_actions": null, "pending_command_payload": null,
        "manager_command_history": null,
    })));
    assert_eq!(agent.state, "running");
    assert!(agent.recent_actions.is_empty() && agent.pending_command_payload.is_empty());
    assert_eq!(agent.extra["credits"], 1234.0);
    assert_eq!(agent.to_map()["credits"], 1234.0);
}

#[test]
fn model_fields_win_over_extra_ones() {
    let mut agent = AgentStatus::new("agent_001");
    agent.extra = map(json!({"custom": "v", "state": "SHOULD_LOSE"}));
    let out = agent.to_map();
    assert_eq!(
        (&out["custom"], &out["state"]),
        (&json!("v"), &json!("unknown"))
    );

    let status = SwarmStatus {
        total_agents: 1,
        extra: map(json!({"aggregate": 42, "total_agents": 999})),
        ..SwarmStatus::default()
    };
    let out = status.to_map();
    assert_eq!(
        (&out["aggregate"], &out["total_agents"]),
        (&json!(42), &json!(1))
    );
}

#[test]
fn a_non_finite_uptime_is_null() {
    for (uptime, expected) in [
        (f64::NAN, Value::Null),
        (f64::INFINITY, Value::Null),
        (f64::NEG_INFINITY, Value::Null),
        (12.5, json!(12.5)),
    ] {
        let status = SwarmStatus {
            uptime_seconds: uptime,
            total_agents: 1,
            running: 1,
            agents: vec![AgentStatus::new("agent_001")],
            ..SwarmStatus::default()
        };
        let out = status.to_map();
        assert_eq!(out["uptime_seconds"], expected);
        assert_eq!(
            (&out["total_agents"], &out["running"]),
            (&json!(1), &json!(1))
        );
        assert_eq!(out["agents"].as_array().map(Vec::len), Some(1));
    }
}

#[test]
fn coercions_accept_numbers_only() {
    assert_eq!(as_int(Some(&json!(7))), 7);
    assert_eq!(as_int(Some(&json!(-7.9))), -7);
    assert_eq!(as_int(Some(&json!(1e300))), i64::MAX);
    assert_eq!(as_int(Some(&json!("7"))), 0);
    assert_eq!(as_int(None), 0);
    assert!((as_float(Some(&json!(3))) - 3.0).abs() < f64::EPSILON);
    assert!(as_float(Some(&json!("x"))).abs() < f64::EPSILON);
    assert_eq!(integer(&json!(2.0)), Some(2));
    assert_eq!(integer(&json!(2.5)), None);
    assert_eq!(rows(json!("not-array")).len(), 0);
    assert_eq!(rows(json!([{"a": 1}, "skip"])), [map(json!({"a": 1}))]);
}

#[test]
fn a_body_is_an_object_or_nothing() {
    for empty in ["", "  \n", "null", "{}"] {
        assert_eq!(decode_json_map(empty.as_bytes()), Some(Object::new()));
    }
    assert_eq!(decode_json_map(br#"{"a":1}"#), Some(map(json!({"a": 1}))));
    let deep = "[".repeat(100_000);
    for bad in [
        "{not json",
        "[]",
        "1",
        "\"x\"",
        "{} trailing",
        deep.as_str(),
    ] {
        assert_eq!(decode_json_map(bad.as_bytes()), None);
    }
    assert_eq!(decode_json_map(b"\xff"), None);
}

#[test]
fn a_batch_is_validated() {
    let read = |body| SpawnBatchRequest::from_map(&map(body));
    let batch = read(json!({"config_paths": ["a"], "name_style": null})).unwrap();
    assert_eq!((batch.group_size, batch.name_style.as_str()), (1, "random"));
    for (body, error) in [
        (json!({}), InvalidBatch::NoPaths),
        (json!({"config_paths": []}), InvalidBatch::NoPaths),
        (json!({"config_paths": "a"}), InvalidBatch::Body),
        (json!({"config_paths": [1]}), InvalidBatch::Body),
        (
            json!({"config_paths": ["a"], "group_size": 0}),
            InvalidBatch::GroupSize,
        ),
        (
            json!({"config_paths": ["a"], "group_size": 1.5}),
            InvalidBatch::Body,
        ),
        (
            json!({"config_paths": ["a"], "group_delay": -1}),
            InvalidBatch::GroupDelay,
        ),
        (
            json!({"config_paths": ["a"], "group_delay": 1e9}),
            InvalidBatch::GroupDelayTooLong,
        ),
        (
            json!({"config_paths": ["a"], "name_base": "a\0b"}),
            InvalidBatch::Body,
        ),
    ] {
        assert_eq!(read(body.clone()), Err(error), "{body}");
    }
}

#[test]
fn commands_are_queued_acknowledged_and_replaced() {
    let mut agent = AgentStatus::new("agent_001");
    let queued = commands::queue(&mut agent, "restart", &Object::new(), 1.0);
    assert_eq!(
        Value::Object(queued),
        json!({"seq": 1, "type": "restart", "payload": {}, "replaces": null})
    );
    assert!(commands::pending(&agent, 0).is_some());
    assert!(
        commands::pending(&agent, 1).is_none(),
        "already acknowledged"
    );
    commands::acknowledge(&mut agent, 1, 2.0);
    assert_eq!(
        (agent.pending_command_seq, &agent.pending_command_type),
        (0, &None)
    );
    assert_eq!(agent.manager_command_history[0]["status"], "acknowledged");

    commands::queue(&mut agent, "pause", &Object::new(), 3.0);
    commands::acknowledge(&mut agent, 999, 4.0);
    assert_eq!(agent.pending_command_seq, 2, "another command's ack");
    let replacing = commands::queue(&mut agent, "resume", &Object::new(), 5.0);
    assert_eq!(replacing["replaces"], 2);
    let history = &agent.manager_command_history;
    assert_eq!(history[1]["status"], "replaced");
    assert_eq!(history[1]["replaced_by"], 3);
    assert_eq!(
        history[0]["status"], "acknowledged",
        "only the newest row changes"
    );

    let cancelled = commands::cancel(&mut agent, "why", 6.0).unwrap();
    assert_eq!(cancelled["cancelled_reason"], "why");
    assert_eq!(commands::cancel(&mut agent, "why", 6.0), None);

    // Also when the process that had the others is gone.
    commands::queue(&mut agent, "restart", &Object::new(), 7.0);
    commands::discard(&mut agent);
    let next = commands::queue(&mut agent, "pause", &Object::new(), 8.0);
    assert_eq!((&next["seq"], &next["replaces"]), (&json!(5), &Value::Null));
}

#[test]
fn command_history_is_bounded() {
    let mut agent = AgentStatus::new("agent_001");
    for _ in 0..40 {
        commands::queue(&mut agent, "pause", &Object::new(), 1.0);
    }
    assert_eq!(agent.manager_command_history.len(), commands::MAX_HISTORY);
    assert_eq!(agent.manager_command_history[24]["seq"], 40);
    agent.pending_command_seq = i64::MAX;
    commands::queue(&mut agent, "pause", &Object::new(), 1.0);
}
