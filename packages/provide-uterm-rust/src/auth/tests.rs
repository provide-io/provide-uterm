// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from the Go `auth` package.

use super::*;

const TEST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGJqWnLIvyDCzhpV1t2AggNKS3gDthWDiSpVLGSAzvHf";
// Golden from Python fingerprint_from_openssh_blob(TEST_KEY).
const TEST_FP: &str = "SHA256:XqZpweMybaBjjjuoJQw5diErbEVG6s7OKwsUQseFXWg";

fn fingerprint(blob: &[u8]) -> Result<String, AuthError> {
    fingerprint_from_openssh_blob(blob)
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

#[test]
fn size_caps() {
    // The limit itself, and that exactly the limit is accepted.
    assert_eq!(MAX_KEY_BYTES, 65_536);
    let mut key = vec![b'a'; MAX_KEY_BYTES];
    assert!(fingerprint(&key).is_ok());
    key.push(b'a');
    assert!(matches!(fingerprint(&key), Err(AuthError::TooLarge)));
}
