// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `models_test.go` and `rules_test.go`.

use std::collections::BTreeSet;

use serde_json::json;

use super::*;

fn annotation(span: Option<AnnotationSpan>) -> Annotation {
    Annotation {
        label: "priv-esc".into(),
        description: "sudo invoked".into(),
        severity: "critical".into(),
        source: "rule-engine".into(),
        principal: "deploy-bot".into(),
        span,
        ..Annotation::default()
    }
}

#[test]
fn annotation_fields_and_to_dict() {
    assert!(Annotation::default().span.is_none());
    let want = json!({
        "label": "priv-esc", "description": "sudo invoked", "severity": "critical",
        "source": "rule-engine", "principal": "deploy-bot", "span": null
    });
    assert_eq!(serde_json::Value::Object(annotation(None).to_dict()), want);
    let with = annotation(Some(AnnotationSpan {
        from_seq: 5,
        to_seq: 15,
    }));
    assert_eq!(with.to_dict()["span"], json!({"from_seq": 5, "to_seq": 15}));
}

#[test]
fn detection_rule_access_and_applies_to() {
    let rule = DetectionRule {
        rule_id: "CRED-001".into(),
        label: "credential-exposure".into(),
        pattern: compile_pattern(r"sudo\s+\w+").unwrap(),
        severity: "high".into(),
        description_template: "Credential exposed: {match}".into(),
        event_types: event_types(&["output", "keystroke"]),
        category: "credential".into(),
    };
    assert!(rule.pattern.is_match("sudo rm -rf /") && !rule.pattern.is_match("ls -la"));
    assert!(rule.applies_to("output") && !rule.applies_to("send"));
}

#[test]
fn builtin_rule_structure() {
    assert_eq!(BUILTIN_RULES.len(), 20);
    let categories: BTreeSet<&str> = BUILTIN_RULES.iter().map(|r| r.category.as_str()).collect();
    let want = [
        "connections",
        "credentials",
        "destructive",
        "escalation",
        "lifecycle",
    ];
    assert_eq!(categories.into_iter().collect::<Vec<_>>(), want);
    assert!(BUILTIN_RULES
        .iter()
        .all(|r| r.event_types == event_types(&["read", "send"])));
    let ids: BTreeSet<&str> = BUILTIN_RULES.iter().map(|r| r.rule_id.as_str()).collect();
    assert_eq!(ids.len(), 20);
}

fn matches(rule_id: &str, text: &str) -> bool {
    let rule = BUILTIN_RULES.iter().find(|r| r.rule_id == rule_id);
    rule.unwrap().pattern.is_match(text)
}

#[test]
fn builtin_positive_matches() {
    let ghp = format!("ghp_{}", "A".repeat(36));
    let ghs = format!("ghs_{}", "b".repeat(40));
    for (id, text) in [
        (
            "cred.aws_access_key",
            "export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE", // pragma: allowlist secret
        ),
        ("cred.aws_access_key", "AKIAIOSFODNN7EXAMPLE"), // pragma: allowlist secret
        ("cred.github_token", ghp.as_str()),
        ("cred.github_token", ghs.as_str()),
        ("cred.generic_secret", "password=hunter2"), // pragma: allowlist secret
        ("cred.generic_secret", "TOKEN: supersecretvalue123"),
        (
            "cred.bearer_token",
            "Authorization: Bearer eyJhbGciOiJSUzI1NiJ9.payload.sig",
        ),
        ("cred.bearer_token", "Bearer eyJhbGciOiJIUzI1NiJ9.test"),
        ("cred.private_key_header", "-----BEGIN RSA PRIVATE KEY-----"), // pragma: allowlist secret
        (
            "cred.private_key_header",
            "-----BEGIN OPENSSH PRIVATE KEY-----", // pragma: allowlist secret
        ),
        ("esc.sudo", "sudo apt-get update"),
        ("esc.sudo", "then sudo reboot"),
        ("esc.su_dash", "su -"),
        ("esc.su_dash", "su - root"),
        ("esc.pkexec", "pkexec /usr/bin/gparted"),
        ("esc.pkexec", "pkexec"),
        ("dest.rm_rf", "rm -rf /tmp/build"),
        ("dest.rm_rf", "sudo rm -rf /"),
        ("dest.drop_table", "DROP TABLE users;"),
        ("dest.drop_table", "drop database mydb;"),
        ("dest.kubectl_delete", "kubectl delete pod mypod"),
        ("dest.kubectl_delete", "kubectl delete namespace staging"),
        ("dest.dd_if", "dd if=/dev/urandom of=/dev/sda"),
        ("dest.mkfs", "mkfs.ext4 /dev/sdb1"),
        ("dest.mkfs", "mkfs.vfat /dev/sdc1"),
        ("conn.ssh", "ssh deploy@example.com"),
        ("conn.ssh", "ssh admin@192.168.1.1 -p 2222"),
        ("conn.curl", "curl http://example.com/api"),
        ("conn.curl", "curl https://api.github.com/repos"),
        ("conn.wget", "wget https://releases.ubuntu.com/latest.iso"),
        ("conn.wget", "wget http://example.com/file.tar.gz"),
        ("conn.scp", "scp file.txt user@host:/remote/path/"),
        ("conn.scp", "scp user@host:/etc/passwd ."),
        ("life.exit", "exit"),
        ("life.exit", "exit 1"),
        ("life.shutdown", "shutdown -h now"),
        ("life.shutdown", "shutdown -r 5"),
        ("life.reboot", "reboot"),
        ("life.reboot", "sudo reboot now"),
        // Python's \s covers the U+001C..U+001F separators.
        ("esc.su_dash", "su\u{1c}-"),
    ] {
        assert!(matches(id, text), "{id} should match {text:?}");
    }
    assert!(!matches("cred.bearer_token", "Bearer abcd\u{1c}efgh"));
}

#[test]
fn normal_text_matches_no_credential_rule() {
    let text = "Hello world, this is a normal terminal output line.";
    for rule in BUILTIN_RULES.iter().filter(|r| r.category == "credentials") {
        assert!(!rule.pattern.is_match(text), "{}", rule.rule_id);
    }
}
