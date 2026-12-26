// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The default secret-redaction rules, patterns verbatim from
//! `provide.uterm.server.bridge.hub.redaction_defaults`.

use std::sync::OnceLock;

use super::{RedactionRule, StreamRedactor};

/// The canonical default rules: anchored credential formats first, the broad
/// generic shapes last.
#[must_use]
pub fn default_rules() -> Vec<RedactionRule> {
    [
        (
            r"\b(?:AKIA|ASIA|AROA|AIDA|AGPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}\b",
            "[AWS_ACCESS_KEY_REDACTED]",
        ),
        (
            r#"(?i:aws[_ -]?secret[_ -]?access[_ -]?key\s*[:=]\s*['\"]?[A-Za-z0-9/+=]{40}['\"]?)"#,
            "[AWS_SECRET_REDACTED]",
        ),
        (
            r"\bgh[opusr]_[A-Za-z0-9_]{36,251}\b",
            "[GITHUB_TOKEN_REDACTED]",
        ),
        (
            r"\bxox[abeprs]-(?:[0-9]+-){2,}[A-Za-z0-9-]{20,}\b",
            "[SLACK_TOKEN_REDACTED]",
        ),
        (
            // At most 32 places where another token could begin: no header of a
            // real one has any, and each of them is tried.
            r"\beyJ[A-Za-z0-9_-][A-Za-z0-9_]*(?:-[A-Za-z0-9_]*){0,32}\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b",
            "[JWT_REDACTED]",
        ),
        (
            // One without its end was cut off: all that follows is taken for it.
            r"-----BEGIN (?:RSA |DSA |EC |OPENSSH |PGP )?PRIVATE KEY-----(?:[\s\S]*?-----END (?:RSA |DSA |EC |OPENSSH |PGP )?PRIVATE KEY-----|[\s\S]*)",
            "[PRIVATE_KEY_REDACTED]",
        ),
        (
            r"(?i:\bauthorization\s*:\s*bearer\s+([A-Za-z0-9._\-+/=]+))",
            "Authorization: Bearer [REDACTED]",
        ),
        (
            r#"(?i:\b(?:password|passwd|pwd)\s*[:=]\s*['\"]?(\S{1,128}?)['\"]?(?=\s|$|,|;|&))"#,
            "[PASSWORD_REDACTED]",
        ),
        (
            r#"(?i:\bapi[_-]?key\s*[:=]\s*['\"]?(\S{6,128}?)['\"]?(?=\s|$|,|;|&))"#,
            "[API_KEY_REDACTED]",
        ),
        (
            r#"(?i:\btoken\s*[:=]\s*['\"]?(\S{8,256}?)['\"]?(?=\s|$|,|;|&))"#,
            "[TOKEN_REDACTED]",
        ),
    ]
    .into_iter()
    .map(|(pattern, replacement)| RedactionRule::new(pattern, replacement))
    .collect()
}

/// `text` without the credentials the [`default_rules`] know, or nothing of it
/// if they are not to be had.
#[must_use]
pub fn redact_credentials(text: &str) -> String {
    static REDACTOR: OnceLock<Option<StreamRedactor>> = OnceLock::new();
    let redactor = REDACTOR.get_or_init(|| StreamRedactor::new(&default_rules()).ok());
    redactor
        .as_ref()
        .map_or_else(|| "[REDACTED]".to_owned(), |redactor| redactor.redact(text))
}
