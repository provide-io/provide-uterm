// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use proptest::prelude::*;
use russh::keys::{key::safe_rng, PrivateKey};

fn key() -> PublicKey {
    let private = PrivateKey::random(&mut safe_rng(), russh::keys::Algorithm::Ed25519).unwrap();
    private.public_key().clone()
}

fn line(prefix: &str, key: &PublicKey) -> String {
    format!("{prefix} {}\n", key.to_openssh().unwrap())
}

fn hashed(name: &str) -> String {
    let salt = b"0123456789abcdefghij".to_vec();
    let mac = Hmac::<Sha1>::new_from_slice(&salt).unwrap();
    let hash = mac.chain_update(name).finalize().into_bytes().into();
    HostPatterns::HashedName { salt, hash }.to_string()
}

fn accepts(patterns: &str, host: &str, port: u16) -> bool {
    let key = key();
    let known = KnownHosts::parse(&line(patterns, &key)).unwrap();
    known.check(host, port, &key).is_ok()
}

#[test]
fn host_patterns_match_as_in_openssh() {
    for (patterns, host, port, want) in [
        ("example.org", "example.org", 22, true),
        ("example.org", "EXAMPLE.org", 22, true),
        ("Example.ORG", "example.org", 22, true),
        ("example.org", "example.org", 2222, false),
        ("[example.org]:2222", "example.org", 2222, true),
        ("[example.org]:2222", "example.org", 22, false),
        ("[example.org]", "example.org", 22, true),
        ("[example.org]:nope", "example.org", 22, false),
        ("[example.org", "example.org", 22, false),
        ("a,b,example.org", "example.org", 22, true),
        ("*.example.org", "a.example.org", 22, true),
        ("*.example.org", "example.org", 22, false),
        ("h?st", "host", 22, true),
        ("h?st", "hst", 22, false),
        ("*.example.org,!bad.example.org", "ok.example.org", 22, true),
        (
            "*.example.org,!bad.example.org",
            "bad.example.org",
            22,
            false,
        ),
        (
            "!bad.example.org,*.example.org",
            "bad.example.org",
            22,
            false,
        ),
        ("[::1]:2222", "::1", 2222, true),
        ("::1", "::1", 22, true),
        (&hashed("example.org"), "example.org", 22, true),
        (&hashed("example.org"), "example.org", 2222, false),
        (&hashed("[example.org]:2222"), "example.org", 2222, true),
        (&hashed("example.org"), "other.org", 22, false),
    ] {
        assert_eq!(
            accepts(patterns, host, port),
            want,
            "{patterns} vs {host}:{port}"
        );
    }
}

#[test]
fn rejections_say_why() {
    let (known_key, other) = (key(), key());
    let known = KnownHosts::parse(&line("h", &known_key)).unwrap();
    known.check("h", 22, &known_key).unwrap();
    let changed = known.check("h", 22, &other).unwrap_err();
    assert!(changed.contains("man-in-the-middle"), "{changed}");
    let unknown = known.check("other", 22, &known_key).unwrap_err();
    assert!(unknown.contains("no key is known"), "{unknown}");
}

#[test]
fn a_revoked_key_is_refused_for_every_host() {
    let key = key();
    let text = line("h", &key) + &line("@revoked elsewhere", &key);
    let reason = KnownHosts::parse(&text)
        .unwrap()
        .check("h", 22, &key)
        .unwrap_err();
    assert!(reason.contains("revoked"), "{reason}");
}

#[test]
fn a_certificate_authority_key_is_not_a_host_key() {
    let key = key();
    let known = KnownHosts::parse(&line("@cert-authority h", &key)).unwrap();
    known.check("h", 22, &key).unwrap_err();
}

#[test]
fn any_recorded_key_of_the_host_will_do() {
    let (first, second) = (key(), key());
    let known = KnownHosts::parse(&(line("h", &first) + &line("h", &second))).unwrap();
    known.check("h", 22, &first).unwrap();
    known.check("h", 22, &second).unwrap();
}

#[test]
fn comments_and_blank_lines_are_skipped_and_garbage_refuses_the_file() {
    let key = key();
    let text = format!("# comment\n\n  {}", line("h", &key));
    KnownHosts::parse(&text)
        .unwrap()
        .check("h", 22, &key)
        .unwrap();
    let error = KnownHosts::parse(&format!("{text}garbage\n")).unwrap_err();
    assert!(error.starts_with("line 4: "), "{error}");
}

/// Key types this client does not verify still appear in real files, and must
/// not make the rest of the file unusable.
#[test]
fn a_file_with_legacy_key_types_still_loads() {
    let key = key();
    // ssh-keygen -t dsa / -t rsa -b 1024 public halves (test-only keys).
    let mpint = |n: u8| [&[0, 0, 0, 1][..], &[n]].concat();
    let mut dss = [&[0, 0, 0, 7][..], b"ssh-dss"].concat();
    dss.extend([7, 5, 3, 2].into_iter().flat_map(mpint));
    let encoded = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(dss)
    };
    let text = format!("old ssh-dss {encoded}\n{}", line("h", &key));
    KnownHosts::parse(&text)
        .unwrap()
        .check("h", 22, &key)
        .unwrap();
}

#[test]
fn files_are_merged_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, big) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("big"),
    );
    let (first, second) = (key(), key());
    std::fs::write(&a, line("a", &first)).unwrap();
    std::fs::write(&b, line("b", &second)).unwrap();
    let known = KnownHosts::load(&[a, b]).unwrap();
    known.check("a", 22, &first).unwrap();
    known.check("b", 22, &second).unwrap();

    let size = usize::try_from(MAX_FILE_BYTES).unwrap() + 1;
    std::fs::write(&big, vec![b'\n'; size]).unwrap();
    let error = KnownHosts::load(&[big]).unwrap_err();
    let too_long = matches!(error, TransportError::InvalidParameter { .. });
    assert!(too_long, "{error}");
    // It may be there later.
    let error = KnownHosts::load(&[dir.path().join("missing")]).unwrap_err();
    let unread = matches!(&error, TransportError::Other(why) if why.starts_with("cannot read "));
    assert!(unread, "{error}");
}

proptest! {
    /// Any text either parses or is refused, and checking never panics.
    #[test]
    fn parsing_is_total(text in "[@|1!*?,\\[\\]: a-z#=\n]{0,80}") {
        let _ = KnownHosts::parse(&text);
        matches_pattern(&text, "host", 22);
    }

    /// The glob matcher agrees with the obvious recursive definition.
    #[test]
    fn globs_match_by_definition(pattern in "[ab*?]{0,7}", text in "[ab]{0,7}") {
        fn slow(p: &[u8], t: &[u8]) -> bool {
            match (p, t) {
                ([], []) => true,
                ([b'*', rest @ ..], _) => slow(rest, t) || (!t.is_empty() && slow(p, &t[1..])),
                ([b'?', p @ ..], [_, t @ ..]) => slow(p, t),
                ([a, p @ ..], [b, t @ ..]) => a == b && slow(p, t),
                _ => false,
            }
        }
        prop_assert_eq!(glob_match(&pattern, &text), slow(pattern.as_bytes(), text.as_bytes()));
    }
}
