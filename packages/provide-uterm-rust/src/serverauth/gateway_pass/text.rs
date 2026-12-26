// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a pass, before anything it says is believed.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;

use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};
use regex::Regex;
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::{Door, GatewayPass, PassRefusal, MAX_PASS_CHARS, PASS_SCHEME};
use crate::serverconfig::session_id_fault;

/// What the header of a pass holds, and nothing beside it.
pub(super) const HEADER: [(&str, &str); 2] = [("alg", "ES256"), ("typ", "uterm-gateway+jwt")];
/// The largest number that every port reads exactly.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const PASS_ID_CHARS: usize = 32;

// 32 bytes in base64 without padding: the last character carries four bits.
static FINGERPRINT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\ASHA256:[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]\z").ok());

/// A pass that can be read, by whomever it was made.
pub(super) struct Read<'a> {
    /// What the signature is over.
    pub(super) signed: &'a str,
    pub(super) signature: Vec<u8>,
    pub(super) pass: GatewayPass,
}

/// Whether `text` may name a gateway.
#[must_use]
pub fn is_gateway_id(text: &str) -> bool {
    let is_letter = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = text.as_bytes();
    bytes.first().is_some_and(is_letter)
        && bytes.len() <= 63
        && bytes.iter().all(|byte| is_letter(byte) || *byte == b'-')
}

/// Whether `text` is the SHA-256 fingerprint of a key, as OpenSSH writes it.
#[must_use]
pub fn is_fingerprint(text: &str) -> bool {
    FINGERPRINT
        .as_ref()
        .is_some_and(|regex| regex.is_match(text))
}

/// Reads the value of an `Authorization` header.
pub(super) fn read(authorization: &str) -> Result<Read<'_>, PassRefusal> {
    let malformed = PassRefusal::Malformed;
    let (scheme, token) = authorization.split_once(' ').ok_or(malformed)?;
    if !scheme.eq_ignore_ascii_case(PASS_SCHEME) || token.len() > MAX_PASS_CHARS {
        return Err(malformed);
    }
    let (signed, signature) = token.rsplit_once('.').ok_or(malformed)?;
    // A third point is no digit.
    let (header, claims) = signed.split_once('.').ok_or(malformed)?;
    let (header, claims) = (fields(header)?, fields(claims)?);
    let signature = decode(signature)?;
    let is_header = |(name, value): &(String, Said)| {
        let is_it = |wanted: &(&str, &str)| wanted.0 == name && *value == wanted.1;
        HEADER.iter().any(is_it)
    };
    if header.len() != HEADER.len() || !header.iter().all(is_header) {
        return Err(PassRefusal::Header);
    }
    let pass = Claims(claims).pass().ok_or(PassRefusal::Claims)?;
    Ok(Read {
        signed,
        signature,
        pass,
    })
}

/// The bytes `text` spells in base64url, if it is the one way to spell them.
fn decode(text: &str) -> Result<Vec<u8>, PassRefusal> {
    let data = BASE64_URL_SAFE_NO_PAD.decode(text);
    data.ok()
        .filter(|data| !data.is_empty())
        .ok_or(PassRefusal::Malformed)
}

/// The members of the JSON object that a part of a pass is.
fn fields(part: &str) -> Result<Vec<(String, Said)>, PassRefusal> {
    let data = decode(part)?;
    let fields = serde_json::from_slice::<Fields>(&data);
    fields.map_or(Err(PassRefusal::Malformed), |fields| Ok(fields.0))
}

/// What a member of a pass may be.
#[derive(PartialEq)]
enum Said {
    Text(String),
    /// A number written in digits alone.
    Whole(u64),
    Other,
}

impl PartialEq<&str> for Said {
    fn eq(&self, text: &&str) -> bool {
        matches!(self, Self::Text(said) if said == text)
    }
}

/// The members of an object, in which no name comes twice. Each is read from
/// its text, so that none can pass for what it is not.
struct Fields(Vec<(String, Said)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Fields;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields: Vec<(String, Said)> = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.iter().any(|(other, _)| *other == name) {
                        return Err(A::Error::custom("a name comes twice"));
                    }
                    let text = value.get();
                    let said = if text.starts_with('"') {
                        // Half of a surrogate pair is no character.
                        Said::Text(serde_json::from_str(text).map_err(A::Error::custom)?)
                    } else if text.bytes().all(|byte| byte.is_ascii_digit()) {
                        text.parse().map_or(Said::Other, Said::Whole)
                    } else {
                        Said::Other
                    };
                    fields.push((name, said));
                }
                Ok(Fields(fields))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

struct Claims(Vec<(String, Said)>);

impl Claims {
    fn take(&mut self, name: &str) -> Option<Said> {
        let at = self.0.iter().position(|(other, _)| other == name)?;
        Some(self.0.swap_remove(at).1)
    }

    fn text(&mut self, name: &str, is_good: impl FnOnce(&str) -> bool) -> Option<String> {
        match self.take(name)? {
            Said::Text(text) if is_good(&text) => Some(text),
            _ => None,
        }
    }

    fn time(&mut self, name: &str) -> Option<u64> {
        match self.take(name)? {
            Said::Whole(time) if time <= MAX_SAFE_INTEGER => Some(time),
            _ => None,
        }
    }

    /// What the claims say, if each is there in its form and no other is.
    fn pass(mut self) -> Option<GatewayPass> {
        let act = self.text("act", |_| true)?;
        let act = Door::from_act(&act)?;
        let pass = GatewayPass {
            gateway: self.text("iss", is_gateway_id)?,
            audience: self.text("aud", |_| true)?,
            issued_at: self.time("iat")?,
            expires_at: self.time("exp")?,
            pass_id: self.text("jti", is_pass_id)?,
            act,
            fingerprint: self.text("fp", is_fingerprint)?,
            address: self.text("ip", is_address)?,
            session_id: match act {
                Door::Open => Some(self.text("sid", |id| session_id_fault(id).is_none())?),
                Door::Key | Door::Sessions => None,
            },
        };
        self.0.is_empty().then_some(pass)
    }
}

fn is_pass_id(text: &str) -> bool {
    let is_digit = |byte: u8| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f');
    text.len() == PASS_ID_CHARS && text.bytes().all(is_digit)
}

/// Whether `text` is an IP address in its one short form, without a zone. An
/// IPv4 address is written as one, never as the IPv6 address it maps to.
fn is_address(text: &str) -> bool {
    if let Ok(address) = text.parse::<Ipv4Addr>() {
        return address.to_string() == text;
    }
    let address = text.parse::<Ipv6Addr>().ok();
    address.is_some_and(|ip| ip.to_ipv4_mapped().is_none() && ip.to_string() == text)
}
