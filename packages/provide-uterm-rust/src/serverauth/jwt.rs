// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading and checking JSON Web Tokens.
//!
//! The checks, their order and their messages are those of `PyJWT`, which the
//! reference uses. The key decides which algorithms can verify at all, before
//! the allow-list is looked at: a shared secret never checks an asymmetric
//! signature, a public key never serves as an HMAC secret, and `none` does
//! not exist.

use std::str::FromStr as _;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::crypto::aws_lc::DEFAULT_PROVIDER;
use jsonwebtoken::{Algorithm, AlgorithmFamily, DecodingKey};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::PublicKey;
use serde_json::{Map, Value};

use super::object;
use crate::pycompat::{is_py_space, loads, strip};

/// The longest token read, in bytes.
pub const MAX_TOKEN_BYTES: usize = 64 * 1024;

/// The shortest HMAC secret accepted, in bytes: the size of a SHA-256 digest
/// (RFC 7518 §3.2).
pub const MIN_HMAC_KEY_BYTES: usize = 32;

/// The RSA modulus sizes accepted, in bytes: 2048 to 8192 bits.
const RSA_MODULUS_BYTES: std::ops::RangeInclusive<usize> = 256..=1024;

const PEM_MARKER: &str = "-----BEGIN";

const PUBLIC_AS_SECRET: JwtError = JwtError::InvalidKey(
    "The specified key is an asymmetric key or x509 certificate and should not be used as an HMAC \
     secret.",
);

/// Why a token was refused. The messages never quote the token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JwtError {
    /// The token is not three readable segments, or `exp` or `nbf` is not a
    /// number.
    #[error("{0}")]
    Decode(String),
    /// The header asks for something this verifier does not do.
    #[error("{0}")]
    InvalidToken(&'static str),
    /// The token's algorithm is missing or not on the allow-list.
    #[error("{0}")]
    InvalidAlgorithm(&'static str),
    /// The configured key cannot check this token.
    #[error("{0}")]
    InvalidKey(&'static str),
    /// The signature is wrong.
    #[error("Signature verification failed")]
    InvalidSignature,
    /// A claim that must be there is not.
    #[error("Token is missing the \"{0}\" claim")]
    MissingClaim(String),
    /// `exp` has passed.
    #[error("Signature has expired")]
    Expired,
    /// `nbf` or `iat`, as named, is in the future.
    #[error("The token is not yet valid ({0})")]
    Immature(&'static str),
    /// `iat` is not a number.
    #[error("Issued At claim (iat) must be an integer.")]
    InvalidIssuedAt,
    /// `iss` is not the expected issuer.
    #[error("{0}")]
    InvalidIssuer(&'static str),
    /// `aud` does not name the expected audience.
    #[error("{0}")]
    InvalidAudience(&'static str),
    /// `sub` is not a string.
    #[error("Subject must be a string")]
    InvalidSubject,
    /// `jti` is not a string.
    #[error("JWT ID must be a string")]
    InvalidJti,
    /// The token is valid, but a claim makes no principal.
    #[error("{0}")]
    Claim(&'static str),
    /// There is no key to check tokens with.
    #[error("jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode")]
    NoKey,
    /// The signing keys could not be fetched, or none is this token's.
    #[error("{0}")]
    Jwks(String),
}

/// What a token is checked against.
#[derive(Debug, Clone, PartialEq)]
pub struct JwtOptions {
    /// The algorithms accepted, spelled exactly.
    pub algorithms: Vec<String>,
    /// The issuer `iss` must be; `None` does not look at it.
    pub issuer: Option<String>,
    /// The audience `aud` must name; `None` refuses a token that has one.
    pub audience: Option<String>,
    /// The clock difference allowed, in seconds. Below zero counts as zero.
    pub leeway: f64,
    /// The claims that must be there.
    pub require: Vec<String>,
}

/// A key that checks signatures, and the algorithms it can do that for.
#[derive(Clone, Debug)]
pub struct JwtVerifier {
    key: DecodingKey,
    algorithms: &'static [Algorithm],
}

impl JwtVerifier {
    /// The key in a `jwt_public_key_pem` setting: a public key as PEM or as
    /// OpenSSH writes it, or else a shared HMAC secret.
    ///
    /// # Errors
    ///
    /// The text is, or holds, a public key or a certificate, but not an RSA,
    /// P-256, P-384 or Ed25519 key in one of these forms; the RSA key is under
    /// 2048 or over 8192 bits; or the shared secret is short.
    pub fn from_key_text(text: &str) -> Result<Self, JwtError> {
        if text.contains(PEM_MARKER) {
            return Self::from_pem(strip(text));
        }
        if is_public_key_text(text) {
            return Self::from_openssh(text).ok_or(PUBLIC_AS_SECRET);
        }
        if is_jwk_text(text) {
            return Err(PUBLIC_AS_SECRET);
        }
        if text.len() < MIN_HMAC_KEY_BYTES {
            return Err(JwtError::InvalidKey(
                "The HMAC secret is shorter than 32 bytes.",
            ));
        }
        let key = DecodingKey::from_secret(text.as_bytes())
            .map_err(|_| JwtError::InvalidKey("HMAC key must not be empty."))?;
        Ok(Self {
            key,
            algorithms: &[Algorithm::HS256, Algorithm::HS384, Algorithm::HS512],
        })
    }

    fn from_pem(text: &str) -> Result<Self, JwtError> {
        let unreadable = JwtError::InvalidKey("Could not parse the provided public key.");
        // The library reads the key out of a certificate, whoever signed it
        // and however long ago it expired. The reference reads none.
        let label = text.split_once(PEM_MARKER).map(|(_, rest)| rest);
        if label.is_some_and(|label| label.trim_start().starts_with("CERTIFICATE")) {
            return Err(unreadable);
        }
        let pem = text.as_bytes();
        if let Ok(key) = DecodingKey::from_ec_pem(pem) {
            return Self::from_ec(key).ok_or(unreadable);
        }
        if let Ok(key) = DecodingKey::from_ed_pem(pem) {
            return Ok(Self::from_ed(key));
        }
        let components = DecodingKey::from_rsa_pem(pem)
            .ok()
            .and_then(|key| Some(key.try_get_as_bytes().ok()?.to_vec()))
            .and_then(|der| {
                (DEFAULT_PROVIDER
                    .key_utils
                    .rsa_pub_components_from_public_key)(&der)
                .ok()
            });
        let (n, e) = components.ok_or(unreadable)?;
        Self::from_rsa(&n, &e)
    }

    /// The key of `type base64 [comment]`, which nothing may come before.
    fn from_openssh(text: &str) -> Option<Self> {
        if text.starts_with(is_py_space) {
            return None;
        }
        match PublicKey::from_openssh(text).ok()?.key_data() {
            KeyData::Rsa(key) => Self::from_rsa(key.n().as_bytes(), key.e().as_bytes()).ok(),
            KeyData::Ecdsa(key) => Self::from_ec(DecodingKey::from_ec_der(key.as_sec1_bytes())),
            KeyData::Ed25519(key) => Some(Self::from_ed(DecodingKey::from_ed_der(&key.0))),
            _ => None,
        }
    }

    fn from_rsa(n: &[u8], e: &[u8]) -> Result<Self, JwtError> {
        let start = n.iter().position(|b| *b != 0).unwrap_or(n.len());
        let n = n.get(start..).unwrap_or_default();
        if !RSA_MODULUS_BYTES.contains(&n.len()) {
            return Err(JwtError::InvalidKey(
                "The RSA key must have 2048 to 8192 bits.",
            ));
        }
        Ok(Self {
            key: DecodingKey::from_rsa_raw_components(n, e),
            algorithms: &[
                Algorithm::RS256,
                Algorithm::RS384,
                Algorithm::RS512,
                Algorithm::PS256,
                Algorithm::PS384,
                Algorithm::PS512,
            ],
        })
    }

    /// An uncompressed point. Its length tells the curve, and the curve the
    /// one algorithm it is for.
    fn from_ec(key: DecodingKey) -> Option<Self> {
        let algorithms: &[Algorithm] = match key.try_get_as_bytes().ok()? {
            [4, rest @ ..] if rest.len() == 64 => &[Algorithm::ES256],
            [4, rest @ ..] if rest.len() == 96 => &[Algorithm::ES384],
            _ => return None,
        };
        Some(Self { key, algorithms })
    }

    fn from_ed(key: DecodingKey) -> Self {
        Self {
            key,
            algorithms: &[Algorithm::EdDSA],
        }
    }

    /// The public key in one entry of a JWK set. `None` for a kind not
    /// supported, which includes shared secrets: a published key set has no
    /// business holding one.
    pub(super) fn from_jwk(jwk: &Map<String, Value>) -> Option<Self> {
        let text = |name: &str| jwk.get(name).and_then(Value::as_str);
        let bytes = |name: &str| {
            URL_SAFE_NO_PAD
                .decode(text(name)?.trim_end_matches('='))
                .ok()
        };
        let mut verifier = match (text("kty")?, text("crv")) {
            ("RSA", _) => Self::from_rsa(&bytes("n")?, &bytes("e")?).ok()?,
            ("EC", Some("P-256" | "P-384")) => {
                Self::from_ec(DecodingKey::from_ec_components(text("x")?, text("y")?).ok()?)?
            }
            ("OKP", Some("Ed25519")) => {
                Self::from_ed(DecodingKey::from_ed_components(text("x")?).ok()?)
            }
            _ => return None,
        };
        if let Some(alg) = text("alg") {
            let alg = Algorithm::from_str(alg).ok()?;
            let bound = verifier.algorithms.iter().position(|a| *a == alg)?;
            verifier.algorithms = verifier.algorithms.get(bound..=bound)?;
        }
        Some(verifier)
    }

    /// What the key can check.
    #[cfg(test)]
    pub(super) fn algorithms(&self) -> &'static [Algorithm] {
        self.algorithms
    }

    /// Whether the key is a shared secret.
    #[must_use]
    pub fn is_shared_secret(&self) -> bool {
        self.key.family() == AlgorithmFamily::Hmac
    }

    /// Checks a token and gives back its claims. `now` is Unix time.
    ///
    /// # Errors
    ///
    /// The first check that failed: the token's form, its algorithm, its
    /// signature, then its claims.
    pub fn decode(
        &self,
        token: &str,
        options: &JwtOptions,
        now: f64,
    ) -> Result<Map<String, Value>, JwtError> {
        let token = UnverifiedToken::parse(token)?;
        self.verify(&token, &options.algorithms)?;
        let claims = parse_object(&token.payload, "payload")?;
        validate_claims(&claims, options, now)?;
        Ok(claims)
    }

    fn verify(&self, token: &UnverifiedToken<'_>, allowed: &[String]) -> Result<(), JwtError> {
        const NOT_ALLOWED: JwtError =
            JwtError::InvalidAlgorithm("The specified alg value is not allowed");
        let alg = match token.header.get("alg") {
            None => return Err(JwtError::InvalidAlgorithm("Algorithm not specified")),
            Some(alg) => alg.as_str().ok_or(NOT_ALLOWED)?,
        };
        if !allowed.iter().any(|one| one == alg) {
            return Err(NOT_ALLOWED);
        }
        let algorithm = Algorithm::from_str(alg)
            .map_err(|_| JwtError::InvalidAlgorithm("Algorithm not supported"))?;
        if !self.algorithms.contains(&algorithm) {
            return Err(JwtError::InvalidKey(if self.is_shared_secret() {
                "Could not parse the provided public key."
            } else {
                "The key is not one for the token's algorithm."
            }));
        }
        // The provider is named, so that the choice cannot depend on which
        // jsonwebtoken features another crate turns on.
        let checker = (DEFAULT_PROVIDER.verifier_factory)(&algorithm, &self.key)
            .map_err(|_| JwtError::InvalidKey("The key is not one for the token's algorithm."))?;
        checker
            .verify(token.signing_input.as_bytes(), &token.signature)
            .map_err(|_| JwtError::InvalidSignature)
    }
}

/// Whether `text` is, or holds, a key anybody may know: a PEM or SSH2 header
/// anywhere, or an OpenSSH public key. As an HMAC secret it would let anybody
/// sign.
pub(super) fn is_public_key_text(text: &str) -> bool {
    if ["-----BEGIN ", "---- BEGIN "]
        .iter()
        .any(|header| text.contains(header))
    {
        return true;
    }
    let text = text.trim_start_matches(is_py_space);
    let Some((kind, _)) = text.split_once(is_py_space) else {
        return false;
    };
    let is_curve = |bits: &str| !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit());
    let mut hardware = ["sk-ssh-", "sk-ecdsa-"].iter();
    ["ssh-rsa", "ssh-dss", "ssh-ed25519"].contains(&kind)
        || kind.strip_prefix("ecdsa-sha2-nistp").is_some_and(is_curve)
        || hardware.any(|prefix| {
            kind.strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty())
        })
}

/// Whether `text` is a JWK, a list of them or a set, which are published too.
fn is_jwk_text(text: &str) -> bool {
    let is_jwk = |value: &Value| value.get("kty").is_some() || value.get("keys").is_some();
    match serde_json::from_str::<Value>(strip(text)) {
        Ok(Value::Array(items)) => items.iter().any(is_jwk),
        Ok(value) => is_jwk(&value),
        Err(_) => false,
    }
}

/// A token taken apart, with nothing checked but its form.
pub(super) struct UnverifiedToken<'a> {
    header: Map<String, Value>,
    signing_input: &'a str,
    payload: Vec<u8>,
    signature: Vec<u8>,
}

impl<'a> UnverifiedToken<'a> {
    pub(super) fn parse(token: &'a str) -> Result<Self, JwtError> {
        if token.len() > MAX_TOKEN_BYTES {
            return Err(JwtError::Decode("Token is too long".to_owned()));
        }
        let segments = token
            .rsplit_once('.')
            .and_then(|(input, sig)| Some((input, input.split_once('.')?, sig)));
        let Some((signing_input, (header, payload), signature)) = segments else {
            return Err(JwtError::Decode("Not enough segments".to_owned()));
        };
        let header = parse_object(&decode_segment(header, "header")?, "header")?;
        let payload = decode_segment(payload, "payload")?;
        let signature = decode_segment(signature, "crypto")?;
        if !matches!(header.get("kid"), None | Some(Value::String(_))) {
            return Err(JwtError::InvalidToken(
                "Key ID header parameter must be a string",
            ));
        }
        // `PyJWT` implements one extension, an unencoded payload, that no
        // session token has a use for.
        if header.contains_key("crit") || header.get("b64") == Some(&Value::Bool(false)) {
            return Err(JwtError::InvalidToken("Unsupported critical extension"));
        }
        Ok(Self {
            header,
            signing_input,
            payload,
            signature,
        })
    }

    pub(super) fn kid(&self) -> Option<&str> {
        self.header.get("kid").and_then(Value::as_str)
    }
}

/// Decodes base64url. Padding is optional, but must be right if there, and
/// so must the unused bits of the last character.
fn decode_segment(segment: &str, name: &str) -> Result<Vec<u8>, JwtError> {
    let stripped = segment.trim_end_matches('=');
    let padding = segment.len() - stripped.len();
    let padded_right = padding == 0 || (padding <= 2 && segment.len().is_multiple_of(4));
    URL_SAFE_NO_PAD
        .decode(stripped)
        .ok()
        .filter(|_| padded_right)
        .ok_or_else(|| JwtError::Decode(format!("Invalid {name} padding")))
}

fn parse_object(bytes: &[u8], name: &str) -> Result<Map<String, Value>, JwtError> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| "not UTF-8".to_owned())
        .and_then(|text| loads(text).map_err(|error| error.to_string()))
        .map_err(|error| JwtError::Decode(format!("Invalid {name} string: {error}")))?;
    object(value)
        .ok_or_else(|| JwtError::Decode(format!("Invalid {name} string: must be a json object")))
}

fn validate_claims(
    claims: &Map<String, Value>,
    options: &JwtOptions,
    now: f64,
) -> Result<(), JwtError> {
    let leeway = options.leeway.max(0.0);
    for name in &options.require {
        if matches!(claims.get(name), None | Some(Value::Null)) {
            return Err(JwtError::MissingClaim(name.clone()));
        }
    }
    if let Some(iat) = claims.get("iat") {
        if whole(iat).ok_or(JwtError::InvalidIssuedAt)? > now + leeway {
            return Err(JwtError::Immature("iat"));
        }
    }
    if let Some(nbf) = claims.get("nbf") {
        let nbf = whole(nbf).ok_or_else(|| {
            JwtError::Decode("Not Before claim (nbf) must be an integer.".to_owned())
        })?;
        if nbf > now + leeway {
            return Err(JwtError::Immature("nbf"));
        }
    }
    if let Some(exp) = claims.get("exp") {
        let exp = whole(exp).ok_or_else(|| {
            JwtError::Decode("Expiration Time claim (exp) must be an integer.".to_owned())
        })?;
        if exp <= now - leeway {
            return Err(JwtError::Expired);
        }
    }
    if let Some(issuer) = &options.issuer {
        check_issuer(claims.get("iss"), issuer)?;
    }
    check_audience(claims.get("aud"), options.audience.as_deref())?;
    if !matches!(claims.get("sub"), None | Some(Value::String(_))) {
        return Err(JwtError::InvalidSubject);
    }
    if !matches!(claims.get("jti"), None | Some(Value::String(_))) {
        return Err(JwtError::InvalidJti);
    }
    Ok(())
}

fn check_issuer(claim: Option<&Value>, issuer: &str) -> Result<(), JwtError> {
    match claim {
        None => Err(JwtError::MissingClaim("iss".to_owned())),
        Some(Value::String(iss)) if iss == issuer => Ok(()),
        Some(Value::String(_)) => Err(JwtError::InvalidIssuer("Invalid issuer")),
        Some(_) => Err(JwtError::InvalidIssuer(
            "Payload Issuer (iss) must be a string",
        )),
    }
}

fn check_audience(claim: Option<&Value>, audience: Option<&str>) -> Result<(), JwtError> {
    let claim = claim.filter(|claim| crate::pycompat::truthy(claim));
    let (claim, audience) = match (claim, audience) {
        (None, None) => return Ok(()),
        (Some(_), None) => return Err(JwtError::InvalidAudience("Invalid audience")),
        (None, Some(_)) => return Err(JwtError::MissingClaim("aud".to_owned())),
        (Some(claim), Some(audience)) => (claim, audience),
    };
    let names = match claim {
        Value::String(one) => Some(vec![one.as_str()]),
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        _ => None,
    };
    let names = names.ok_or(JwtError::InvalidAudience("Invalid claim format in token"))?;
    if names.contains(&audience) {
        Ok(())
    } else {
        Err(JwtError::InvalidAudience("Audience doesn't match"))
    }
}

/// Python's `int(value)`, as a float: a number loses its fraction, and a
/// string must spell a whole number.
fn whole(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        Value::Number(number) => {
            let text = number.to_string();
            let read: f64 = text.parse().ok()?;
            // An integer past the range of a float is still an integer.
            let is_integer = !text.contains(['.', 'e', 'E']);
            (is_integer || read.is_finite()).then_some(read.trunc())
        }
        Value::String(text) => {
            let text = strip(text);
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            let grouped = digits
                .split('_')
                .all(|group| !group.is_empty() && group.bytes().all(|b| b.is_ascii_digit()));
            grouped
                .then(|| text.replace('_', "").parse().ok())
                .flatten()
        }
        _ => None,
    }
}
