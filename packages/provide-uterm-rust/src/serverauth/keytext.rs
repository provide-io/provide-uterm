// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Telling a public key from a shared secret.
//!
//! Both are configured as text in the same setting. A public key taken for an
//! HMAC secret lets anybody who has read it sign.

use base64::alphabet::STANDARD;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode::Indifferent;
use base64::Engine as _;
use serde_json::Value;

use crate::pycompat::{is_py_space, strip};

const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OID: u8 = 0x06;
const SEQUENCE: u8 = 0x30;

/// Base64 as Python reads it: what the last digit has too many bits for is
/// ignored.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(Indifferent),
);

/// Whether `text` is, or holds, a key anybody may know: a PEM or SSH2 header
/// anywhere, an OpenSSH public key, or the base64 of a public key or of a
/// certificate, which is what is left of a PEM without its header lines.
pub(super) fn is_public_key_text(text: &str) -> bool {
    is_marked(text) || from_base64(text).is_some_and(|der| is_public_der(&der))
}

fn is_marked(text: &str) -> bool {
    let is_there = |header: &&str| text.contains(*header);
    if ["-----BEGIN ", "---- BEGIN "].iter().any(is_there) {
        return true;
    }
    let text = text.trim_start_matches(is_py_space);
    let Some((kind, _)) = text.split_once(is_py_space) else {
        return false;
    };
    let is_curve = |bits: &str| !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit());
    let is_kind_of = |prefix: &&str| kind.strip_prefix(*prefix).is_some_and(|k| !k.is_empty());
    ["ssh-rsa", "ssh-dss", "ssh-ed25519"].contains(&kind)
        || kind.strip_prefix("ecdsa-sha2-nistp").is_some_and(is_curve)
        || ["sk-ssh-", "sk-ecdsa-"].iter().any(is_kind_of)
}

/// Whether `text` is a JWK, a list of them or a set, which are published too.
pub(super) fn is_jwk_text(text: &str) -> bool {
    let is_jwk = |value: &Value| value.get("kty").is_some() || value.get("keys").is_some();
    match serde_json::from_str::<Value>(strip(text)) {
        Ok(Value::Array(items)) => items.iter().any(is_jwk),
        Ok(value) => is_jwk(&value),
        Err(_) => false,
    }
}

/// What `text` spells in either base64 alphabet, padded or not.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    let digits: String = text
        .chars()
        .filter(|c| !is_py_space(*c))
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    LENIENT.decode(digits.trim_end_matches('=')).ok()
}

/// The DER elements `data` consists of, as tag and content; none unless they
/// fill it.
fn elements(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    let mut left = data;
    // There are fewer elements than bytes, as each has two at least.
    for _ in data {
        if left.is_empty() {
            return found;
        }
        let Some((tag, content, rest)) = element(left) else {
            break;
        };
        found.push((tag, content));
        left = rest;
    }
    Vec::new()
}

/// The first element of `data`, and what follows it.
fn element(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&[tag, length], rest) = data.split_first_chunk::<2>()?;
    let (size, rest) = if length < 0x80 {
        (usize::from(length), rest)
    } else {
        let (long, rest) = rest.split_at_checked(usize::from(length & 0x7f))?;
        let size = long.iter().try_fold(0_usize, |size, byte| {
            size.checked_mul(256)?.checked_add(usize::from(*byte))
        });
        (size?, rest)
    };
    let (content, rest) = rest.split_at_checked(size)?;
    Some((tag, content, rest))
}

/// Whether `data` is a `SubjectPublicKeyInfo`, a PKCS#1 public key or a
/// certificate.
pub(super) fn is_public_der(data: &[u8]) -> bool {
    let [(SEQUENCE, outer)] = elements(data)[..] else {
        return false;
    };
    // The algorithm stands before the bits, and starts with its name.
    let algorithm = match elements(outer)[..] {
        [(INTEGER, _), (INTEGER, _)] => return true,
        [(SEQUENCE, algorithm), (BIT_STRING, _)]
        | [(SEQUENCE, _), (SEQUENCE, algorithm), (BIT_STRING, _)] => algorithm,
        _ => return false,
    };
    matches!(elements(algorithm).first(), Some((OID, _)))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn der(tag: u8, content: &[u8]) -> Vec<u8> {
        let size = u8::try_from(content.len()).unwrap();
        [&[tag, size], content].concat()
    }

    type Parts<'a> = &'a [(u8, &'a [u8])];

    fn is_public(parts: Parts<'_>) -> bool {
        let parts = parts.iter().flat_map(|(tag, content)| der(*tag, content));
        is_public_der(&der(SEQUENCE, &parts.collect::<Vec<u8>>()))
    }

    #[test]
    fn a_public_key_is_known_by_its_parts() {
        let named = der(OID, &[42]);
        let nested = der(SEQUENCE, &named);
        assert!(is_public(&[(INTEGER, &[7]), (INTEGER, &[3])]));
        assert!(is_public(&[(SEQUENCE, &named), (BIT_STRING, &[0])]));
        assert!(is_public(&[
            (SEQUENCE, &[]),
            (SEQUENCE, &named),
            (BIT_STRING, &[0])
        ]));
        let others: [Parts<'_>; 9] = [
            &[],
            &[(INTEGER, &[7])],
            &[(INTEGER, &[7]), (INTEGER, &[3]), (INTEGER, &[3])],
            &[(SEQUENCE, &[]), (BIT_STRING, &[0])],
            &[(SEQUENCE, &nested), (BIT_STRING, &[0])],
            &[(SEQUENCE, &named), (SEQUENCE, &[]), (BIT_STRING, &[0])],
            &[(SEQUENCE, &named), (INTEGER, &[0])],
            &[(SEQUENCE, &named)],
            // PKCS#8: a private key, which nobody should know.
            &[(INTEGER, &[0]), (SEQUENCE, &named), (0x04, &[0])],
        ];
        for other in others {
            assert!(!is_public(other), "{other:?}");
        }
        let numbers = [der(INTEGER, &[7]), der(INTEGER, &[3])].concat();
        assert!(!is_public_der(&der(0x31, &numbers)), "not a sequence");
        let twice = der(SEQUENCE, &numbers).repeat(2);
        assert!(!is_public_der(&twice), "something follows it");
    }

    #[test]
    fn lengths_are_read_in_every_form() {
        let long = [&[4, 0x81, 0x80][..], &[9; 0x80]].concat();
        assert_eq!(elements(&long), [(4, &[9; 0x80][..])]);
        let longer = [&[4, 0x82, 0x01, 0x02][..], &[9; 0x102]].concat();
        assert_eq!(elements(&longer), [(4, &[9; 0x102][..])]);
        assert_eq!(elements(&[4, 0x80, 5, 0]), [(4, &[][..]), (5, &[][..])]);
        for bad in [
            &[4][..],
            &[4, 1],
            &[4, 0x81],
            &[4, 0x82, 1],
            &[4, 0x81, 2, 9],
            &[5, 0, 4, 1],
            &[&[4, 0x89, 1][..], &[0; 8]].concat(),
        ] {
            assert!(elements(bad).is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn base64_is_read_as_the_reference_reads_it() {
        assert_eq!(from_base64(" -_\n8= =").unwrap(), [0xfb, 0xff]);
        // Too many bits in the last digit.
        assert_eq!(from_base64("+/9").unwrap(), [0xfb, 0xff]);
        for bad in ["AAAAA", "A=A=", "a.b"] {
            assert!(from_base64(bad).is_none(), "{bad}");
        }
    }

    proptest! {
        #[test]
        fn anything_can_be_asked_about(data in prop::collection::vec(any::<u8>(), 0..64)) {
            let _ = is_public_key_text(&LENIENT.encode(&data));
            let filled: usize = elements(&data).iter().map(|(_, content)| content.len()).sum();
            prop_assert!(filled <= data.len());
        }
    }
}
