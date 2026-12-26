// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Credential masking applied to matches before they reach a description.

use std::sync::LazyLock;

use regex::Regex;

use super::regex::must_compile;

/// Replaces every credential-shaped substring of a match.
pub const SECRET_MARKER: &str = "[SECRET]";

/// The masks, in application order: port of `SECRET_MASKS` in
/// `provide.uterm.annotation._masking`, strings identical (the differential
/// golden pins them). Each mask has three groups: kept prefix, secret, kept
/// suffix. A match in which they have no part stays as it is: it passes over a
/// text at once in which no secret can begin.
pub const SECRET_MASK_PATTERNS: [&str; 9] = [
    r#"([Aa][Uu][Tt][Hh][Oo][Rr][Ii][Zz][Aa][Tt][Ii][Oo][Nn][ \t]*:[ \t]*)([^'"\r\n]+)()"#,
    r#"((?:[Bb][Ee][Aa][Rr][Ee][Rr]|[Bb][Aa][Ss][Ii][Cc])[ \t\n\r\f\v]+)([^ \t\n\r\f\v'"]+)()"#,
    concat!(
        r#"((?:[Pp][Aa][Ss][Ss][Ww][Oo][Rr][Dd]|[Pp][Aa][Ss][Ss][Ww][Dd]|[Ss][Ee][Cc][Rr][Ee][Tt]"#,
        r#"|[Tt][Oo][Kk][Ee][Nn]|[Aa][Pp][Ii][_-]?[Kk][Ee][Yy])['"]?[ \t]*[=:][ \t]*['"]?)"#,
        r#"([^ \t\n\r\f\v'"]+)()"#,
    ),
    concat!(
        r#"((?:^|[ \t])(?:-[uU][ \t]*|--(?:user|proxy-user|password|http-password|ftp-password|proxy-password)"#,
        r#"(?:[ \t]+|=))['"]?)([^ \t\n\r\f\v'"]+)()"#,
    ),
    r#"(://)([^/ \t\n\r\f\v@:'"]*:[^/ \t\n\r\f\v@'"]*)(@)"#,
    r"()(AKIA[0-9A-Z]{12,})()",
    r"()(gh[psourx]_[A-Za-z0-9_]{8,})()",
    r"()(eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*)()|eyJ[A-Za-z0-9_-]+",
    r"(-----BEGIN[ \t]+(?:[A-Z][A-Z ]*)?PRIVATE KEY-----)([^-]+)()",
];

static SECRET_MASKS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    SECRET_MASK_PATTERNS
        .iter()
        .map(|p| must_compile(p))
        .collect()
});

/// Return `text` with every credential-shaped substring replaced by
/// [`SECRET_MARKER`].
pub fn mask_secrets(text: &str) -> String {
    SECRET_MASKS
        .iter()
        .fold(text.to_owned(), |acc, mask| mask_one(mask, &acc))
}

/// Replace group 2 of every non-overlapping match of `mask`.
fn mask_one(mask: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for secret in mask.captures_iter(text).filter_map(|c| c.get(2)) {
        out.push_str(text.get(last..secret.start()).unwrap_or_default());
        out.push_str(SECRET_MARKER);
        last = secret.end();
    }
    out.push_str(text.get(last..).unwrap_or_default());
    out
}
