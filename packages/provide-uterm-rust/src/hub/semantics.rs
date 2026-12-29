// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Splitting shell command chains (Python `bridge/hub/semantics.py`).

/// Splits a command chain at `&&`, `||`, `;` and `|` outside quotes, so a gate
/// can judge every command in it. Parts are trimmed and empty ones dropped.
#[must_use]
pub fn split_commands(chain: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote = None;
    let mut start = 0;
    let mut chars = chain.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' if quote != Some('\'') => {
                chars.next();
            }
            '\'' | '"' if quote == Some(c) => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(c),
            ';' | '|' | '&' if quote.is_none() => {
                let doubled = c != ';' && chars.peek().is_some_and(|(_, next)| *next == c);
                if c == '&' && !doubled {
                    continue;
                }
                parts.push(chain.get(start..at).unwrap_or_default());
                if doubled {
                    chars.next();
                }
                start = chars.peek().map_or(chain.len(), |(next, _)| *next);
            }
            _ => {}
        }
    }
    parts.push(chain.get(start..).unwrap_or_default());
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::split_commands;

    #[test]
    fn splits_outside_quotes() {
        assert_eq!(split_commands("").len(), 0);
        assert_eq!(split_commands(" ; ").len(), 0);
        assert_eq!(split_commands("ls"), ["ls"]);
        assert_eq!(
            split_commands("a && b || c; d | e"),
            ["a", "b", "c", "d", "e"]
        );
        assert_eq!(split_commands("sleep 1 & ls"), ["sleep 1 & ls"]);
        assert_eq!(
            split_commands("echo 'a;b' \"c|d\";e"),
            ["echo 'a;b' \"c|d\"", "e"]
        );
        assert_eq!(split_commands("echo a\\;b;c"), ["echo a\\;b", "c"]);
        // A backslash is literal in single quotes, so the quote closes.
        assert_eq!(split_commands("echo 'a\\';b"), ["echo 'a\\'", "b"]);
        assert_eq!(split_commands("echo \"a\\\";b\""), ["echo \"a\\\";b\""]);
        assert_eq!(split_commands("a|||b"), ["a", "b"]);
        assert_eq!(split_commands("é;ü"), ["é", "ü"]);
    }

    proptest! {
        #[test]
        fn never_panics_and_parts_come_from_the_input(chain in "[a-z;|&'\"\\\\é ]{0,40}") {
            for part in split_commands(&chain) {
                prop_assert!(chain.contains(part));
                prop_assert!(!part.is_empty());
            }
        }
    }
}
