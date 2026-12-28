// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading the line of a public SSH key, and the names people give to things
//! (Python `server/ssh_key_text.py`).
//!
//! A person pastes the content of `id_ed25519.pub`. What is taken and what is
//! refused is in `docs/decisions/ard-ssh-gateway-login.md`, and the corpus `sshkeys` holds
//! every port to it.
//!
//! Whether the point of an elliptic key is on its curve is not asked: with a
//! point that is not, nobody can log in.

use base64::prelude::{Engine as _, BASE64_STANDARD, BASE64_STANDARD_NO_PAD};
use sha2::{Digest as _, Sha256};

#[cfg(test)]
mod tests;

/// The longest line that is read, in bytes.
pub const MAX_KEY_LINE_BYTES: usize = 16 * 1024;
/// The shortest RSA key that is taken.
pub const MIN_RSA_BITS: usize = 3072;
/// The longest one.
pub const MAX_RSA_BITS: usize = 16384;
/// The longest name of a key, in characters.
pub const MAX_KEY_NAME_CHARS: usize = 64;

const RSA: &str = "ssh-rsa";
const DSA: &str = "ssh-dss";
/// Each type that has a point, with the name of its curve, the length of the
/// uncompressed point, and whether it is in hardware.
const POINTS: [(&str, &str, usize, bool); 6] = [
    ("ssh-ed25519", "", 32, false),
    ("sk-ssh-ed25519@openssh.com", "", 32, true),
    ("ecdsa-sha2-nistp256", "nistp256", 65, false),
    ("ecdsa-sha2-nistp384", "nistp384", 97, false),
    ("ecdsa-sha2-nistp521", "nistp521", 133, false),
    ("sk-ecdsa-sha2-nistp256@openssh.com", "nistp256", 65, true),
];

/// Text that is no key to log in with. The message is for the person who sent
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SshKeyTextError {
    /// Longer than [`MAX_KEY_LINE_BYTES`].
    #[error("the public key is longer than 16 KiB")]
    Size,
    /// A private key.
    #[error(
        "this is a private key, which nobody but its owner may see: make a new key pair, \
         and add the file that ends in .pub"
    )]
    Private,
    /// More than one line.
    #[error("a public key is one line")]
    Lines,
    /// Control characters.
    #[error("the public key holds control characters")]
    Characters,
    /// Nothing.
    #[error("the public key is empty")]
    Empty,
    /// A DSA key.
    #[error("DSA keys are not taken")]
    Dsa,
    /// A certificate.
    #[error("certificates are not taken: add the key itself")]
    Certificate,
    /// Something stands before the key.
    #[error("the line starts with options: add the key without them")]
    Options,
    /// Another type, or no key.
    #[error(
        "this is no public key of a type that is taken: ssh-ed25519, \
         ecdsa-sha2-nistp256/384/521, their sk- forms, and ssh-rsa from 3072 bits"
    )]
    Type,
    /// A key that is not whole.
    #[error("the public key is damaged: copy the whole line of the file that ends in .pub")]
    Damaged,
    /// An RSA key that is too short or too long.
    #[error("an RSA key needs 3072 to 16384 bits")]
    RsaSize,
}

impl SshKeyTextError {
    /// The word of the corpus.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Private => "private",
            Self::Lines => "lines",
            Self::Characters => "characters",
            Self::Empty => "empty",
            Self::Dsa => "dsa",
            Self::Certificate => "certificate",
            Self::Options => "options",
            Self::Type => "type",
            Self::Damaged => "damaged",
            Self::RsaSize => "rsa_size",
        }
    }
}

/// A public key without its comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyLine {
    /// Its type, such as `ssh-ed25519`.
    pub key_type: String,
    /// The type and the key.
    pub text: String,
    /// `SHA256:` and 43 characters.
    pub fingerprint: String,
}

/// The key in `line`, as in `id_ed25519.pub`.
///
/// # Errors
/// Why it is not taken.
pub fn parse_public_key(line: &str) -> Result<PublicKeyLine, SshKeyTextError> {
    if line.len() > MAX_KEY_LINE_BYTES {
        return Err(SshKeyTextError::Size);
    }
    if line.contains("PRIVATE KEY-") {
        return Err(SshKeyTextError::Private);
    }
    let line = line.trim_matches([' ', '\t', '\r', '\n']);
    if line.contains(['\n', '\r']) {
        return Err(SshKeyTextError::Lines);
    }
    if line.contains(|c: char| c.is_ascii_control() && c != '\t') {
        return Err(SshKeyTextError::Characters);
    }
    let mut fields = line.split([' ', '\t']).filter(|field| !field.is_empty());
    let kind = fields.next().ok_or(SshKeyTextError::Empty)?;
    if !is_taken(kind) {
        return Err(why_not(kind, fields));
    }
    let key = fields.next().ok_or(SshKeyTextError::Damaged)?;
    // Another spelling of the same bytes would be the same key under another
    // text, which this does not decode either.
    let blob = BASE64_STANDARD.decode(key);
    let blob = blob.map_err(|_| SshKeyTextError::Damaged)?;
    check(kind, &blob)?;
    Ok(PublicKeyLine {
        key_type: kind.to_owned(),
        text: format!("{kind} {key}"),
        fingerprint: fingerprint(&blob),
    })
}

/// The fingerprint of a key in the form it has on the wire, as OpenSSH writes
/// it.
#[must_use]
pub fn fingerprint(blob: &[u8]) -> String {
    let digest = BASE64_STANDARD_NO_PAD.encode(Sha256::digest(blob));
    format!("SHA256:{digest}")
}

/// `text` without the spaces around it, or `None` if it cannot name a key.
#[must_use]
pub fn clean_name(text: &str) -> Option<&str> {
    let name = text.trim_matches(' ');
    is_plain_text(name, MAX_KEY_NAME_CHARS).then_some(name)
}

/// Whether `text` can name something: not empty, not longer than so many
/// characters, no controls, and no space around it.
#[must_use]
pub fn is_plain_text(text: &str, max_chars: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= max_chars
        && !text.starts_with(' ')
        && !text.ends_with(' ')
        && !text.contains(is_unseen)
}

/// `text` without what a terminal would act on or a reader would not see.
#[must_use]
pub fn without_controls(text: &str) -> String {
    text.chars().filter(|c| !is_unseen(*c)).collect()
}

/// The controls of ASCII and Latin-1, the breaks of lines and paragraphs, and
/// the marks of direction: what can hide or turn around the text beside it.
fn is_unseen(c: char) -> bool {
    let marks = ['\u{200e}', '\u{200f}'].contains(&c);
    c.is_control()
        || marks
        || ('\u{2028}'..='\u{202e}').contains(&c)
        || ('\u{2066}'..='\u{2069}').contains(&c)
}

/// Whether a key of this type is taken.
#[must_use]
pub fn is_taken(kind: &str) -> bool {
    kind == RSA || POINTS.iter().any(|(name, ..)| *name == kind)
}

fn is_certificate(kind: &str) -> bool {
    let named = kind.strip_suffix("@openssh.com");
    named
        .and_then(|named| named.rsplit_once("-cert-v"))
        .is_some_and(|(kind, version)| {
            !kind.is_empty()
                && !version.is_empty()
                && version.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// Why a line that begins with something else than a type is refused.
fn why_not<'a>(kind: &str, mut others: impl Iterator<Item = &'a str>) -> SshKeyTextError {
    let is_type = |field: &str| is_taken(field) || field == DSA || is_certificate(field);
    if kind == DSA {
        SshKeyTextError::Dsa
    } else if is_certificate(kind) {
        SshKeyTextError::Certificate
    } else if others.any(is_type) {
        SshKeyTextError::Options
    } else {
        SshKeyTextError::Type
    }
}

fn check(kind: &str, blob: &[u8]) -> Result<(), SshKeyTextError> {
    let parts = strings(blob).ok_or(SshKeyTextError::Damaged)?;
    let (name, parts) = parts.split_first().ok_or(SshKeyTextError::Damaged)?;
    if *name != kind.as_bytes() {
        return Err(SshKeyTextError::Damaged);
    }
    let Some((_, curve, length, hardware)) = POINTS.iter().find(|(name, ..)| *name == kind) else {
        return check_rsa(parts);
    };
    // A key in hardware names an application behind the point.
    let (parts, is_whole) = match parts {
        [parts @ .., _application] if *hardware => (parts, true),
        parts => (parts, !hardware),
    };
    let is_sound = match parts {
        [point] => curve.is_empty() && point.len() == *length,
        [name, point] => {
            !curve.is_empty()
                && *name == curve.as_bytes()
                && point.len() == *length
                && point.first() == Some(&4)
        }
        _ => false,
    };
    if is_whole && is_sound {
        Ok(())
    } else {
        Err(SshKeyTextError::Damaged)
    }
}

/// The strings that `blob` is made of; each has its length before it.
fn strings(mut blob: &[u8]) -> Option<Vec<&[u8]>> {
    let mut parts = Vec::new();
    while !blob.is_empty() {
        let (length, rest) = blob.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
        let (part, rest) = rest.split_at_checked(length)?;
        parts.push(part);
        blob = rest;
    }
    Some(parts)
}

fn check_rsa(parts: &[&[u8]]) -> Result<(), SshKeyTextError> {
    let [exponent, modulus] = parts else {
        return Err(SshKeyTextError::Damaged);
    };
    let (Some(exponent_bits), Some(bits)) = (odd_bits(exponent), odd_bits(modulus)) else {
        return Err(SshKeyTextError::Damaged);
    };
    if !(2..=24).contains(&exponent_bits) {
        return Err(SshKeyTextError::Damaged);
    }
    if !(MIN_RSA_BITS..=MAX_RSA_BITS).contains(&bits) {
        return Err(SshKeyTextError::RsaSize);
    }
    Ok(())
}

/// How many bits the odd number has that `part` spells in the one way there is:
/// a zero before a first bit that is set, and no other.
fn odd_bits(part: &[u8]) -> Option<usize> {
    let digits = match part {
        [0, rest @ ..] if rest.first()? >= &0x80 => rest,
        [first, ..] if (1..0x80).contains(first) => part,
        _ => return None,
    };
    let first = digits.first()?;
    let is_odd = digits.last()? & 1 == 1;
    let bits = digits.len() * 8 - usize::try_from(first.leading_zeros()).ok()?;
    is_odd.then_some(bits)
}
