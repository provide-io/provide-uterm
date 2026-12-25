// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of what a caller is shown of the screen of a session
//! somebody holds the lease of.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use async_trait::async_trait;
use provide_uterm::hub::{OutputPolicyGate, PolicyContext, PolicyGateError, RestHijackRequest};
use provide_uterm::redaction::RedactionRule;
use serde_json::{json, Value};
use server_support::{golden, token};
use server_ws_kit::{hub, worker, Setup};

/// Rules by the role of whoever reads.
struct ByRole(Value);

#[async_trait]
impl OutputPolicyGate for ByRole {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let role = context.role.unwrap().as_str();
        let rules = self.0[role].as_array().map_or(&[][..], Vec::as_slice);
        let text = |rule: &Value, key: &str| rule[key].as_str().unwrap().to_owned();
        Ok(rules
            .iter()
            .map(|rule| RedactionRule::new(text(rule, "pattern"), text(rule, "replacement")))
            .collect())
    }
}

#[tokio::test]
async fn a_leases_snapshot_is_what_its_reader_may_see() {
    let corpus = golden("security_output");
    let cases = corpus["hijack_snapshot"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let name = &case["name"];
        let policy = case["policy"].clone();
        let setup = Setup::new().hub(move |hub| {
            if !policy.is_null() {
                hub.output_policy_gate = Some(Arc::new(ByRole(policy)));
            }
        });
        let server = setup.start().await;
        let mut worker = worker(&server, "s").await;
        worker.send(case["stored"].clone()).await;
        let fresh = hub(&server).wait_for_snapshot("s", 10_000, Some(0)).await;
        assert!(fresh.is_some(), "{name}");
        let request = RestHijackRequest {
            owner: "holder".to_owned(),
            lease_s: 60,
            hijack_id: "abc123".to_owned(),
            acquired_by: Some("alice".to_owned()),
        };
        let taken = hub(&server).try_acquire_rest_hijack("s", request).await;
        taken.unwrap();
        let reader = token("alice", case["role"].as_str().unwrap(), json!({}));
        let path = "/worker/s/hijack/abc123/snapshot?wait_ms=50";
        let reply = server.get(path, &reader).await;
        assert_eq!(reply.status, 200, "{name}: {}", reply.body);
        let hidden = !case["snapshot"].to_string().contains("SECRET-1");
        assert_eq!(!reply.body.contains("SECRET-1"), hidden, "{name}");
        let reply = reply.json();
        // A worker's frame gets its defaults on the way in; the reference's was
        // put into the hub as it is.
        for (key, value) in case["snapshot"].as_object().unwrap() {
            assert_eq!(&reply["snapshot"][key], value, "{name}: {key}");
        }
        assert_eq!(reply["prompt_id"], case["prompt_id"], "{name}");
        // The server would wait for it to leave.
        drop(worker);
        server.stop().await;
    }
}
