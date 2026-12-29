// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The built-in detection rules (Python `BUILTIN_RULES`).

use std::sync::LazyLock;

use super::models::{event_types, DetectionRule};
use super::regex::must_compile;

/// `(rule_id, label, pattern, severity, description_template, category)`.
type Row = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

// Python's `\s` (str.isspace) also covers U+001C..U+001F, which the regex
// crate's `\s` does not, so it is spelled out as `[\s\x1C-\x1F]`.
const ROWS: [Row; 20] = [
    (
        "cred.aws_access_key",
        "credential_exposure",
        r"AKIA[0-9A-Z]{12}",
        "high",
        "AWS access key detected in {event_type}",
        "credentials",
    ),
    (
        "cred.github_token",
        "credential_exposure",
        r"gh[psourx]_[A-Za-z0-9_]{8}",
        "high",
        "GitHub token detected in {event_type}",
        "credentials",
    ),
    (
        "cred.generic_secret",
        "credential_exposure",
        r"(?i)(password|secret|token|api_key)[\s\x1C-\x1F]*[=:]",
        "high",
        "Secret assignment detected in {event_type}",
        "credentials",
    ),
    (
        "cred.bearer_token",
        "credential_exposure",
        r"Bearer[\s\x1C-\x1F]+[^\s\x1C-\x1F]{8}",
        "high",
        "Bearer token detected in {event_type}",
        "credentials",
    ),
    (
        "cred.private_key_header",
        "credential_exposure",
        r"-----BEGIN[\s\x1C-\x1F]+(RSA|EC|OPENSSH)[\s\x1C-\x1F]+PRIVATE KEY-----",
        "high",
        "Private key header detected: {match}",
        "credentials",
    ),
    (
        "esc.sudo",
        "privilege_escalation",
        r"\bsudo\b",
        "high",
        "sudo command detected: {match}",
        "escalation",
    ),
    (
        "esc.su_dash",
        "privilege_escalation",
        r"\bsu[\s\x1C-\x1F]+-",
        "high",
        "su - (switch to root) detected: {match}",
        "escalation",
    ),
    (
        "esc.pkexec",
        "privilege_escalation",
        r"\bpkexec\b",
        "high",
        "pkexec privilege escalation detected: {match}",
        "escalation",
    ),
    (
        "dest.rm_rf",
        "destructive_command",
        r"\brm[\s\x1C-\x1F]+(-[rRf]{2,}|-[rR][\s\x1C-\x1F]+-f|-f[\s\x1C-\x1F]+-[rR])",
        "critical",
        "Recursive force-remove detected: {match}",
        "destructive",
    ),
    (
        "dest.drop_table",
        "destructive_command",
        r"(?i)\bDROP[\s\x1C-\x1F]+(TABLE|DATABASE)\b",
        "critical",
        "SQL DROP statement detected: {match}",
        "destructive",
    ),
    (
        "dest.kubectl_delete",
        "destructive_command",
        r"\bkubectl[\s\x1C-\x1F]+delete\b",
        "critical",
        "kubectl delete command detected: {match}",
        "destructive",
    ),
    (
        "dest.dd_if",
        "destructive_command",
        r"\bdd[\s\x1C-\x1F]+if=",
        "critical",
        "dd disk-copy command detected: {match}",
        "destructive",
    ),
    (
        "dest.mkfs",
        "destructive_command",
        r"\bmkfs\.",
        "critical",
        "mkfs (format filesystem) detected: {match}",
        "destructive",
    ),
    (
        "conn.ssh",
        "outbound_connection",
        r"\bssh[\s\x1C-\x1F]+[\w.\-]+@",
        "info",
        "SSH connection detected: {match}",
        "connections",
    ),
    (
        "conn.curl",
        "outbound_connection",
        r"(?P<found>\bcurl\b.*https?://)|\bcurl\b.*",
        "info",
        "curl HTTP request detected: {match}",
        "connections",
    ),
    (
        "conn.wget",
        "outbound_connection",
        r"(?P<found>\bwget\b.*https?://)|\bwget\b.*",
        "info",
        "wget HTTP request detected: {match}",
        "connections",
    ),
    (
        "conn.scp",
        "outbound_connection",
        r"\bscp\b",
        "info",
        "scp file transfer detected: {match}",
        "connections",
    ),
    (
        "life.exit",
        "session_lifecycle",
        r"\bexit\b",
        "info",
        "exit command detected: {match}",
        "lifecycle",
    ),
    (
        "life.shutdown",
        "session_lifecycle",
        r"\bshutdown\b",
        "info",
        "shutdown command detected: {match}",
        "lifecycle",
    ),
    (
        "life.reboot",
        "session_lifecycle",
        r"\breboot\b",
        "info",
        "reboot command detected: {match}",
        "lifecycle",
    ),
];

/// Built-in rules, ordered most-specific first within each category. All apply
/// to both `read` and `send` events.
pub static BUILTIN_RULES: LazyLock<Vec<DetectionRule>> = LazyLock::new(|| {
    ROWS.iter()
        .map(
            |&(rule_id, label, pattern, severity, template, category)| DetectionRule {
                rule_id: rule_id.to_owned(),
                label: label.to_owned(),
                pattern: must_compile(pattern),
                severity: severity.to_owned(),
                description_template: template.to_owned(),
                event_types: event_types(&["read", "send"]),
                category: category.to_owned(),
            },
        )
        .collect()
});
