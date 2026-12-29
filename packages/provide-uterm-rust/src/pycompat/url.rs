// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A URL as viewers and logs may see it.

use std::net::Ipv6Addr;

const MASK: &str = "***";

/// The schemes that `urlunsplit` writes `//` for although no host is named.
const WITH_HOST: [&str; 26] = [
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];

/// `url` with its userinfo, query and fragment masked, which is where the
/// credentials of an endpoint are.
///
/// The parts are those of Python's `urlsplit`. Masked whole is a URL of which
/// that cannot be said: one that cannot be read, and one with an `@` after the
/// host. There, a user name or a password with a `/`, `?` or `#` in it ended the
/// host early, and what looks like host, port and path is part of it.
pub(crate) fn display_url(url: &str) -> String {
    shown(url, true).unwrap_or_else(|| MASK.to_owned())
}

/// `url` without its userinfo, query and fragment, or masked whole as by
/// [`display_url`].
pub(crate) fn bare_url(url: &str) -> String {
    shown(url, false).unwrap_or_else(|| MASK.to_owned())
}

/// `url` with the mask in place of its secrets, or nothing if not `marked`.
fn shown(url: &str, marked: bool) -> Option<String> {
    let url = url.trim_start_matches(|c| c <= ' ');
    let url: String = url.chars().filter(|c| !"\t\r\n".contains(*c)).collect();
    let (scheme, rest) = split_scheme(&url);
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (netloc, path) = match rest.strip_prefix("//") {
        Some(rest) => {
            let (netloc, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            (Some(netloc), path)
        }
        None => (None, rest),
    };
    if [path, query, fragment]
        .iter()
        .any(|part| part.contains('@'))
    {
        return None;
    }
    let mut out = String::new();
    if !scheme.is_empty() {
        out.push_str(&scheme);
        out.push(':');
    }
    if let Some(netloc) = netloc {
        let (userinfo, place) = match netloc.rsplit_once('@') {
            Some((userinfo, place)) => (Some(userinfo), place),
            None => (None, netloc),
        };
        is_readable(netloc, place)?;
        // `file:///etc`: no host, and still written with `//`.
        let is_named = !netloc.is_empty() || path.starts_with("//");
        if is_named || WITH_HOST.contains(&scheme.as_str()) {
            out.push_str("//");
        }
        if marked && userinfo.is_some() {
            out.push_str("***@");
        }
        out.push_str(place);
    } else {
        let is_rooted = path.is_empty() || path.starts_with('/');
        if is_rooted && WITH_HOST.contains(&scheme.as_str()) {
            out.push_str("//");
        }
    }
    out.push_str(path);
    for (mark, secret) in [('?', query), ('#', fragment)] {
        if marked && !secret.is_empty() {
            out.push(mark);
            out.push_str(MASK);
        }
    }
    Some(out)
}

/// The scheme in lower case, empty if there is none, and what follows it.
pub(crate) fn split_scheme(url: &str) -> (String, &str) {
    let is_scheme = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_alphabetic())
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    };
    match url.split_once(':') {
        Some((scheme, rest)) if is_scheme(scheme) => (scheme.to_ascii_lowercase(), rest),
        _ => (String::new(), url),
    }
}

/// Whether the host and the port in `place`, all after the userinfo of
/// `netloc`, can be told apart.
fn is_readable(netloc: &str, place: &str) -> Option<()> {
    // Some symbols stand for one that divides a URL, such as a wide `@`. The
    // reference refuses just those.
    let is_symbol = |c: char| !c.is_ascii() && !c.is_alphanumeric();
    if netloc.contains(is_symbol) || netloc.contains('[') != netloc.contains(']') {
        return None;
    }
    let port = if netloc.contains('[') {
        let (before, rest) = netloc.split_once('[')?;
        let (host, after) = rest.split_once(']')?;
        let has_place = before.is_empty() || before.ends_with('@');
        let is_address = host.parse::<Ipv6Addr>().is_ok();
        if !has_place || !is_address || place.len() != rest.len().saturating_add(1) {
            return None;
        }
        match after.strip_prefix(':') {
            Some(port) => port,
            None if after.is_empty() => "",
            None => return None,
        }
    } else {
        place.split_once(':').map_or("", |(_, port)| port)
    };
    let is_number = port.bytes().all(|b| b.is_ascii_digit());
    let digits = port.trim_start_matches('0');
    (is_number && (digits.is_empty() || digits.parse::<u16>().is_ok())).then_some(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::Value;

    use super::{bare_url, display_url};

    #[test]
    fn urls_are_shown_as_the_reference_shows_them() {
        let corpus = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_requests_golden.json"
        );
        let corpus = std::fs::read_to_string(corpus).unwrap();
        let corpus: Value = serde_json::from_str(&corpus).unwrap();
        let cases = corpus["shown_urls"].as_array().unwrap();
        assert_eq!(cases.len(), 21);
        for case in cases {
            let shown = display_url(case["url"].as_str().unwrap());
            assert_eq!(case["shown"], shown, "{case}");
        }
    }

    #[test]
    fn a_failed_connection_names_the_place_only() {
        let corpus = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/ws_transport_golden.json"
        );
        let corpus = std::fs::read_to_string(corpus).unwrap();
        let corpus: Value = serde_json::from_str(&corpus).unwrap();
        let cases = corpus["shown_urls"].as_array().unwrap();
        assert_eq!(cases.len(), 15);
        for case in cases {
            let shown = bare_url(case["url"].as_str().unwrap());
            let message = format!("Failed to connect to {shown}");
            assert_eq!(case["message"], message, "{case}");
        }
    }

    /// What the reference's `display_url` makes of them.
    #[test]
    fn odd_urls() {
        for (url, shown) in [
            ("", ""),
            ("nonsense", "nonsense"),
            ("nonsense?key=s", "nonsense?***"),
            ("HTTPS://H.example", "https://H.example"),
            (" \u{1}https://h\n/x\t", "https://h/x"),
            ("1http://u:p@h/", "***"),
            ("https:/hook", "https:///hook"),
            ("https:hook", "https:hook"),
            ("https:", "https://"),
            ("https:///hook", "https:///hook"),
            ("mailto:a@b", "***"),
            ("mailto:a", "mailto:a"),
            ("//h/x?a@b", "***"),
            ("//h/x#a@b", "***"),
            ("x:///y", "x:/y"),
            ("//u@h/x", "//***@h/x"),
            ("//h/x", "//h/x"),
            ("https://h?a#b", "https://h?***#***"),
            ("https://h:/x", "https://h:/x"),
            ("https://h:0/", "https://h:0/"),
            ("https://h:00080/", "https://h:00080/"),
            ("https://h:65535/", "https://h:65535/"),
            ("https://h:65536/", "***"),
            ("https://h:+1/", "***"),
            ("https://h:1:2/", "***"),
            ("https://[::1]/", "https://[::1]/"),
            ("https://u:p@[::1]:9/", "https://***@[::1]:9/"),
            ("https://::1]/", "***"),
            ("https://[h]/", "***"),
            ("https://[::1]9/", "***"),
            ("https://x[::1]/", "***"),
            ("https://[::1]@h/", "***"),
            (
                "https://b\u{fc}cher.example/",
                "https://b\u{fc}cher.example/",
            ),
            ("https://hunter2\u{ff20}h/", "***"),
        ] {
            assert_eq!(display_url(url), shown, "{url:?}");
        }
    }

    proptest! {
        #[test]
        fn what_is_secret_is_never_shown(
            before in "(https?|wss?)://[a-z:%]{0,4}",
            after in "[a-z0-9:@/?#%\\[\\].\u{ff20}]{0,16}",
        ) {
            // Wherever it comes, an `@` may end a userinfo.
            let shown = display_url(&format!("{before}hunter2{after}"));
            prop_assert!(!after.contains('@') || !shown.contains("hunter2"), "{shown}");
            let bare = bare_url(&format!("{before}{after}?hunter2"));
            prop_assert!(!bare.contains("hunter2") && !bare.contains(['?', '#']), "{bare}");
        }
    }
}
