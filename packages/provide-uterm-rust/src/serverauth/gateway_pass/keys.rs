// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two halves of a gateway's key: what a server checks a pass with, and what
//! the gateway makes one with.

use std::fmt;
use std::sync::Arc;

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair as _, ParsedPublicKey, ECDSA_P256_SHA256_FIXED,
    ECDSA_P256_SHA256_FIXED_SIGNING,
};
use base64::prelude::{Engine as _, BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde_json::json;

use super::text::HEADER;
use super::{Door, PASS_LIFETIME_S, PASS_SCHEME};
use crate::serverauth::keytext::is_public_der;

/// The bytes of a signature: two numbers, one after the other.
const SIGNATURE_BYTES: usize = 64;

/// Why a text is no key of a gateway. It never quotes the text, since whatever
/// was put there may be a private key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GatewayKeyError {
    /// Something else than a public key in PEM.
    #[error("is not a public key in PEM")]
    NotPem,
    /// A key on another curve, or of another kind.
    #[error("is not a P-256 key")]
    NotP256,
}

/// The public key of a gateway. Two are equal when they are one key, however it
/// was written.
#[derive(Clone)]
pub struct GatewayKey {
    key: Arc<ParsedPublicKey>,
    /// The key as every one that is equal to it is written.
    der: Vec<u8>,
}

impl PartialEq for GatewayKey {
    fn eq(&self, other: &Self) -> bool {
        self.der == other.der
    }
}

impl Eq for GatewayKey {}

impl fmt::Debug for GatewayKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("GatewayKey").finish_non_exhaustive()
    }
}

impl GatewayKey {
    /// Reads the key from its PEM.
    ///
    /// # Errors
    /// When it is no P-256 public key.
    pub fn from_pem(pem: &str) -> Result<Self, GatewayKeyError> {
        let der = unwrap_pem(pem, "PUBLIC KEY").filter(|der| is_public_der(der));
        let der = der.ok_or(GatewayKeyError::NotPem)?;
        let key = ParsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, der);
        let key = key.map_err(|_| GatewayKeyError::NotP256)?;
        let der = key.as_der().map_err(|_| GatewayKeyError::NotP256)?;
        let der = der.as_ref().to_vec();
        Ok(Self {
            key: Arc::new(key),
            der,
        })
    }

    pub(super) fn has_signed(&self, signed: &[u8], signature: &[u8]) -> bool {
        signature.len() == SIGNATURE_BYTES && self.key.verify_sig(signed, signature).is_ok()
    }
}

/// What a pass is to say.
#[derive(Debug, Clone, Copy)]
pub struct PassToMake<'a> {
    /// The name of the gateway.
    pub gateway: &'a str,
    /// The origin of the server.
    pub audience: &'a str,
    /// The door.
    pub door: Door,
    /// The key that was proved.
    pub fingerprint: &'a str,
    /// Where from.
    pub address: &'a str,
    /// The session, at the door [`Door::Open`].
    pub session_id: Option<&'a str>,
}

/// The private key of a gateway.
pub struct GatewaySigner(EcdsaKeyPair);

impl fmt::Debug for GatewaySigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("GatewaySigner").finish_non_exhaustive()
    }
}

impl GatewaySigner {
    /// A new key.
    ///
    /// # Errors
    /// When the system gives none.
    pub fn generate() -> Result<Self, GatewayKeyError> {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING);
        key.map(Self).map_err(|_| GatewayKeyError::NotP256)
    }

    /// Reads the key from its PKCS #8 PEM without a passphrase.
    ///
    /// # Errors
    /// When it is no P-256 private key.
    pub fn from_pem(pem: &str) -> Result<Self, GatewayKeyError> {
        let der = unwrap_pem(pem, "PRIVATE KEY").ok_or(GatewayKeyError::NotPem)?;
        let der = zeroize::Zeroizing::new(der);
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der);
        key.map(Self).map_err(|_| GatewayKeyError::NotP256)
    }

    /// The private key as PKCS #8 in PEM.
    ///
    /// # Errors
    /// When it cannot be written.
    pub fn to_pem(&self) -> Result<zeroize::Zeroizing<String>, GatewayKeyError> {
        let der = self.0.to_pkcs8v1().map_err(|_| GatewayKeyError::NotP256)?;
        Ok(zeroize::Zeroizing::new(wrap_pem(
            der.as_ref(),
            "PRIVATE KEY",
        )))
    }

    /// The public half, as the server's configuration wants it.
    ///
    /// # Errors
    /// When it cannot be written.
    pub fn public_pem(&self) -> Result<String, GatewayKeyError> {
        let der = self.0.public_key().as_der();
        let der = der.map_err(|_| GatewayKeyError::NotP256)?;
        Ok(wrap_pem(der.as_ref(), "PUBLIC KEY"))
    }

    /// The value of the `Authorization` header for one request made `now`, in
    /// seconds.
    ///
    /// # Errors
    /// When the system has no random numbers.
    pub fn make_pass(&self, pass: &PassToMake<'_>, now: u64) -> Result<String, getrandom::Error> {
        let mut id = [0; 16];
        getrandom::getrandom(&mut id)?;
        let mut claims = json!({
            "iss": pass.gateway,
            "aud": pass.audience,
            "iat": now,
            "exp": now + PASS_LIFETIME_S,
            "jti": hex::encode(id),
            "act": pass.door.as_str(),
            "fp": pass.fingerprint,
            "ip": pass.address,
        });
        if let (Some(claims), Some(id)) = (claims.as_object_mut(), pass.session_id) {
            claims.insert("sid".to_owned(), id.into());
        }
        let encode = |data: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(data);
        let header: serde_json::Map<_, _> = HEADER
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).into()))
            .collect();
        let header = serde_json::Value::from(header).to_string();
        let signed = format!(
            "{}.{}",
            encode(header.as_bytes()),
            encode(claims.to_string().as_bytes())
        );
        // The numbers of a signature come from the system as well.
        let signature = self.0.sign(&SystemRandom::new(), signed.as_bytes());
        let signature = signature.map_err(|_| getrandom::Error::UNEXPECTED)?;
        Ok(format!(
            "{PASS_SCHEME} {signed}.{}",
            encode(signature.as_ref())
        ))
    }
}

/// The bytes of the block `label` in a PEM text.
fn unwrap_pem(pem: &str, label: &str) -> Option<Vec<u8>> {
    let (_, after) = pem.split_once(&format!("-----BEGIN {label}-----"))?;
    let (body, _) = after.split_once(&format!("-----END {label}-----"))?;
    let digits: String = body.split_ascii_whitespace().collect();
    BASE64_STANDARD.decode(digits).ok()
}

fn wrap_pem(der: &[u8], label: &str) -> String {
    let digits = BASE64_STANDARD.encode(der);
    let mut pem = format!("-----BEGIN {label}-----\n");
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && at % 64 == 0 {
            pem.push('\n');
        }
        pem.push(digit);
    }
    pem + &format!("\n-----END {label}-----\n")
}
