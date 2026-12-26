// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from the Go `auth` package.

use serde_json::json;

use super::authorized_keys::{find_first_token_end, parse_options, split_options};
use super::*;

const TEST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGJqWnLIvyDCzhpV1t2AggNKS3gDthWDiSpVLGSAzvHf";
// Golden from Python fingerprint_from_openssh_blob(TEST_KEY).
const TEST_FP: &str = "SHA256:XqZpweMybaBjjjuoJQw5diErbEVG6s7OKwsUQseFXWg";

fn fingerprint(blob: &[u8]) -> Result<String, AuthError> {
    fingerprint_from_openssh_blob(blob)
}

async fn resolve_in(lines: &[&str], fp: &str) -> Option<ResolvedIdentity> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("authorized_keys");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write");
    AuthorizedKeysFileResolver::new(path)
        .resolve(fp, b"", "")
        .await
        .expect("resolve")
}

#[test]
fn fingerprints_text_and_binary_forms() {
    assert_eq!(fingerprint(TEST_KEY.as_bytes()).expect("text"), TEST_FP);
    let spaced = format!("  {TEST_KEY} alice@laptop\n");
    assert_eq!(fingerprint(spaced.as_bytes()).expect("spaced"), TEST_FP);
    let binary = KEY_BASE64
        .decode(TEST_KEY.trim_start_matches("ssh-ed25519 "))
        .expect("payload");
    assert_eq!(fingerprint(&binary).expect("binary"), TEST_FP);
}

/// One Ed25519 key in 43 ends in a byte that reads as space.
#[test]
fn every_byte_of_a_binary_key_counts() {
    let key = binary_pubkey(TEST_KEY.as_bytes()).unwrap();
    let seen = |blob: &[u8]| fingerprint(blob).unwrap();
    for space in *b"\t\n\x0b\x0c\r " {
        let ends = [&key[..key.len() - 1], &[space]].concat();
        let begins = [&[space], key.as_slice()].concat();
        for blob in [&ends, &begins] {
            let digest = KEY_BASE64.encode(Sha256::digest(blob));
            let wanted = format!("SHA256:{}", digest.trim_end_matches('='));
            assert_eq!(seen(blob), wanted);
        }
        // The text of a key names the same key.
        let line = format!(" ssh-ed25519 {} alice\n", KEY_BASE64.encode(&ends));
        assert_eq!(seen(line.as_bytes()), seen(&ends));
    }
}

#[test]
fn fingerprint_errors() {
    assert!(matches!(
        fingerprint(b"ssh-ed25519"),
        Err(AuthError::MalformedKey)
    ));
    for bad in [&b"ssh-ed25519 !!!notb64"[..], b"ssh-rsa AAAB="] {
        assert!(matches!(fingerprint(bad), Err(AuthError::InvalidBase64(_))));
    }
    assert!(fingerprint(b"  ").is_ok());
}

#[tokio::test]
async fn size_caps() {
    // The limits themselves, and that exactly the limit is accepted.
    assert_eq!((MAX_KEY_BYTES, MAX_KEYS_FILE_BYTES), (65_536, 16_777_216));
    let mut key = vec![b'a'; MAX_KEY_BYTES];
    assert!(fingerprint(&key).is_ok());
    key.push(b'a');
    assert!(matches!(fingerprint(&key), Err(AuthError::TooLarge)));
    let mut line = format!("{TEST_KEY} ");
    line.push_str(&"c".repeat(MAX_KEY_BYTES - line.len()));
    assert!(parse_authorized_keys_line(&line).is_ok());
    line.push('c');
    let parsed = parse_authorized_keys_line(&line);
    assert!(matches!(parsed, Err(AuthError::TooLarge)));

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("authorized_keys");
    let file = std::fs::File::create(&path).expect("create");
    let resolver = AuthorizedKeysFileResolver::new(path);
    file.set_len(MAX_KEYS_FILE_BYTES).expect("grow");
    let got = resolver.resolve(TEST_FP, b"", "").await;
    assert!(got.expect("a full file").is_none());
    file.set_len(MAX_KEYS_FILE_BYTES + 1).expect("grow");
    let got = resolver.resolve(TEST_FP, b"", "").await;
    assert!(matches!(got, Err(AuthError::TooLarge)));
}

/// Only a missing file means "no keys": one that cannot be read is an error,
/// not an empty list.
#[tokio::test]
async fn an_unreadable_file_is_not_an_empty_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = AuthorizedKeysFileResolver::new(dir.path().join("none"));
    assert!(missing
        .resolve(TEST_FP, b"", "")
        .await
        .expect("none")
        .is_none());
    let file = dir.path().join("file");
    std::fs::write(&file, "").expect("write");
    // Opening a path through a plain file fails, and not with "not found".
    let below = AuthorizedKeysFileResolver::new(file.join("keys"));
    let got = below.resolve(TEST_FP, b"", "").await;
    assert!(matches!(got, Err(AuthError::Io(_))));
}

#[tokio::test]
async fn null_resolver_knows_nobody() {
    let got = NullResolver.resolve(TEST_FP, b"", "alice").await;
    assert!(got.expect("ok").is_none());
}

#[tokio::test]
async fn subject_from_comment_or_fingerprint() {
    let commented = format!("{TEST_KEY} alice@laptop");
    let ident = resolve_in(&[&commented], TEST_FP).await.expect("hit");
    assert_eq!(ident.subject, "alice@laptop");
    assert!(ident.claims.is_empty());
    assert_eq!(ident.fingerprint, TEST_FP);
    let bare = resolve_in(&[TEST_KEY], TEST_FP).await.expect("hit");
    assert_eq!(bare.subject, format!("key:{TEST_FP}"));
}

#[tokio::test]
async fn options_and_claims() {
    let line = format!(
        r#"subject="sre:alice",claim-role="oncall",no-pty,command="echo hi, there" {TEST_KEY} comment here"#
    );
    let ident = resolve_in(&[&line], TEST_FP).await.expect("hit");
    assert_eq!(ident.subject, "sre:alice");
    assert_eq!(
        Value::Object(ident.claims),
        json!({"role": "oncall", "_options": {"no-pty": true, "command": "echo hi, there"}})
    );
}

#[tokio::test]
async fn comments_blank_and_malformed_lines_are_skipped() {
    let valid = format!("{TEST_KEY} survivor@host");
    let lines = [
        "# a comment",
        "",
        "ssh-ed25519",
        "ssh-ed25519 !!!bad b64",
        "option-only-token",
        "ssh-ed25519 ké",
        &valid,
    ];
    let ident = resolve_in(&lines, TEST_FP).await.expect("hit");
    assert_eq!(ident.subject, "survivor@host");
}

#[tokio::test]
async fn unknown_missing_and_unreadable() {
    assert!(resolve_in(&[TEST_KEY], "SHA256:unknown").await.is_none());
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = AuthorizedKeysFileResolver::new(dir.path().join("nope"));
    assert!(missing
        .resolve(TEST_FP, b"", "")
        .await
        .expect("ok")
        .is_none());
    let directory = AuthorizedKeysFileResolver::new(dir.path());
    assert!(matches!(
        directory.resolve(TEST_FP, b"", "").await,
        Err(AuthError::Io(_))
    ));
}

#[test]
fn token_and_option_splitting() {
    for (input, want) in [
        ("abc def", 3),
        (r#"command="echo hi",no-pty rest"#, 24),
        ("noquotes", 8),
        (r#"a"unclosed quote"#, 16),
    ] {
        assert_eq!(find_first_token_end(input), want, "{input}");
    }
    let got = parse_options(r#"flag,key="v",empty="",spaced = "x y""#);
    assert_eq!(
        Value::Object(got),
        json!({"flag": true, "key": "v", "empty": "", "spaced": "x y"})
    );
    assert_eq!(split_options(r#"a="1,2",b,,c"#), [r#"a="1,2""#, "b", "c"]);
    assert!(split_options("").is_empty());
}
