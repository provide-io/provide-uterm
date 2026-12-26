// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the audit log says of the session and fan-out routes. One test, as
//! the log is the whole process's.

#![cfg(test)]

mod server_support;

use std::sync::Arc;

use provide_telemetry::Logger;
use provide_uterm::hub::new_real_clock;
use provide_uterm::serverconfig::FileProfileStore;
use serde_json::{json, Map, Value};
use server_support::{config, golden, token, TestServer};
use tempfile::TempDir;

/// The records since the last call, without where and when.
fn audited() -> Vec<Value> {
    let events = Logger::drain_events_for_tests();
    let audits = events
        .into_iter()
        .filter(|event| event.target == "provide.uterm.audit");
    audits
        .map(|event| {
            let field = |name: &str| event.context.get(name).cloned().unwrap_or_default();
            assert_eq!(field("source_ip"), "127.0.0.1");
            assert!(field("ts").as_f64().is_some_and(|ts| ts > 0.0));
            assert_eq!(field("audit"), true);
            assert!(!event.message.contains('\n'), "{}", event.message);
            let names = ["action", "principal", "session_id", "detail"];
            names
                .map(|name| (name.to_owned(), field(name)))
                .into_iter()
                .collect::<Map<_, _>>()
        })
        .map(Value::Object)
        .collect()
}

fn record(action: &str, principal: &str, session_id: &str, detail: &Value) -> Value {
    json!({"action": action, "principal": principal, "session_id": session_id, "detail": detail})
}

#[tokio::test]
async fn each_change_is_audited_and_each_refusal_is_not() {
    let root = TempDir::new().unwrap();
    let mut config = config();
    config.fanout_allow_unknown_members = true;
    let store = Arc::new(FileProfileStore::new(root.path(), new_real_clock()));
    let server = TestServer::start_with(config, |builder| builder.profiles(store)).await;
    // Whatever a token holds cannot forge a line of the log.
    let subject = "root\naudit action=forged";
    let admin = token(subject, "admin", json!({}));
    let send = |method: &'static str, path: &str, token: &str, body: Value| {
        let (server, path, token) = (&server, path.to_owned(), token.to_owned());
        async move { server.send(method, &path, &token, Some(&body)).await }
    };
    audited();

    let made = json!({"session_id": "s1", "connector_type": "shell"});
    send("POST", "/api/sessions", &admin, made.clone()).await;
    assert_eq!(
        audited(),
        [record("session.create", subject, "s1", &json!({}))]
    );

    let secret = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
    let note = json!({"label": "note", "description": secret});
    send("POST", "/api/sessions/s1/annotate", &admin, note).await;
    let records = audited();
    assert_eq!(
        (records.len(), &records[0]["action"]),
        (1, &json!("session.annotate"))
    );
    assert!(!records[0].to_string().contains(secret), "{}", records[0]);

    send("DELETE", "/api/sessions/s1", &admin, json!({})).await;
    assert_eq!(
        audited(),
        [record("session.delete", subject, "s1", &json!({}))]
    );

    for id in ["s2", "s3"] {
        server.add_session(id, None, "public");
    }
    let filter = json!({"state": "stopped"});
    send("DELETE", "/api/sessions", &admin, json!({"filter": filter})).await;
    let detail = json!({"count": 2, "filter": filter});
    assert_eq!(
        audited(),
        [record("session.bulk_delete", subject, "s2,s3", &detail)]
    );

    let reply = send("POST", "/api/profiles", &admin, json!({"name": "box"})).await;
    let profile = reply.json()["profile_id"].clone();
    let path = format!("/api/profiles/{}/connect", profile.as_str().unwrap());
    let password = json!({"password": "hunter2"}); // pragma: allowlist secret
    let reply = send("POST", &path, &admin, password).await;
    let id = reply.json()["session_id"].as_str().unwrap().to_owned();
    let detail = json!({"profile_id": profile});
    assert_eq!(audited(), [record("session.create", subject, &id, &detail)]);

    // The fan-out records the reference was recorded to write.
    let recorded = golden("fanout_routes")["audit"].clone();
    let actions = [
        "fanout.create_group",
        "fanout.send",
        "fanout.grant_access",
        "fanout.delete_group",
    ];
    let body = json!({"name": "g", "worker_ids": ["w1"], "quiesce_ms": 1, "max_response_ms": 1});
    let reply = send("POST", "/api/fanout/groups", &admin, body).await;
    let group = format!(
        "/api/fanout/groups/{}",
        reply.json()["group_id"].as_str().unwrap()
    );
    let long = json!({"data": "echo hi; ".repeat(50)});
    send("POST", &format!("{group}/send"), &admin, long).await;
    send(
        "POST",
        &format!("{group}/grants"),
        &admin,
        json!({"grantee": "bob"}),
    )
    .await;
    send("DELETE", &group, &admin, json!({})).await;
    let records = audited();
    assert_eq!(records.len(), actions.len());
    for (record, action) in records.iter().zip(actions) {
        assert_eq!(
            (&record["action"], &record["principal"]),
            (&json!(action), &json!(subject))
        );
        let mut events = recorded.as_array().unwrap().iter();
        let expected = events.find(|event| event["event"] == action).unwrap();
        let keys = |detail: &Value| {
            let detail = detail.as_object().unwrap();
            let mut keys: Vec<String> = detail.keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(
            keys(&record["detail"]),
            keys(&expected["detail"]),
            "{action}"
        );
    }
    let command = records[1]["detail"]["command"].as_str().unwrap();
    assert!(command.starts_with("echo hi; ") && command.len() == 120);

    // Refused, unknown or malformed: nothing was done.
    server.add_session("s4", None, "public");
    for (method, path, token, body) in [
        ("POST", "/api/sessions", &server.tokens.viewer, made.clone()),
        ("POST", "/api/sessions", &admin, json!([])),
        (
            "DELETE",
            "/api/sessions/s4",
            &server.tokens.operator,
            json!({}),
        ),
        ("DELETE", "/api/sessions/gone", &admin, json!({})),
        (
            "DELETE",
            "/api/sessions",
            &server.tokens.operator,
            json!({}),
        ),
        ("POST", "/api/sessions/s4/annotate", &admin, json!({})),
        (
            "POST",
            "/api/fanout/groups",
            &server.tokens.operator,
            json!({}),
        ),
        ("DELETE", "/api/fanout/groups/gone", &admin, json!({})),
    ] {
        let reply = send(method, path, token, body).await;
        assert!(reply.status >= 400, "{method} {path}");
    }
    assert_eq!(audited(), Vec::<Value>::new());
    server.stop().await;
}
