// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whatever text arrives as a token, a key or a key set is read or refused.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use proptest::prelude::*;
use serde_json::{json as value, Map, Value};

use super::super::jwks::signing_keys;
use super::super::{JwtOptions, JwtVerifier};
use super::{KEY, NOW};
use crate::pycompat::strategies::json;

fn options() -> JwtOptions {
    JwtOptions {
        algorithms: ["HS256", "HS512", "RS256", "ES256", "EdDSA"]
            .map(str::to_owned)
            .to_vec(),
        issuer: None,
        audience: None,
        leeway: 15.0,
        require: Vec::new(),
    }
}

proptest! {
    /// Nothing passes that was not signed with the key: neither text, nor what
    /// has a token's shape, whatever algorithm its header names.
    #[test]
    fn no_unsigned_token_passes(
        text in any::<String>(),
        header in json(),
        algorithm in prop::sample::select(vec!["none", "HS256", "HS512", "RS256", "ES256", "EdDSA"]),
        claims in json(),
        signature in prop::collection::vec(any::<u8>(), 0..80),
    ) {
        let key = JwtVerifier::from_key_text(KEY).unwrap();
        prop_assert!(key.decode(&text, &options(), NOW).is_err());
        let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        for header in [header, value!({"alg": algorithm, "typ": "JWT"})] {
            let token = format!("{}.{}.{}", part(&header), part(&claims), URL_SAFE_NO_PAD.encode(&signature));
            prop_assert!(key.decode(&token, &options(), NOW).is_err());
        }
    }

    /// Key text is a PEM key, a shared secret or an error, and text that claims
    /// to be PEM is never taken for a shared secret.
    #[test]
    fn any_key_text_is_read_or_refused(
        text in any::<String>(),
        label in prop::sample::select(vec!["PUBLIC KEY", "RSA PUBLIC KEY", "CERTIFICATE", ""]),
        body in "[A-Za-z0-9+/=\\n]{0,200}",
    ) {
        let _ = JwtVerifier::from_key_text(&text);
        let pem = format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n");
        if let Ok(key) = JwtVerifier::from_key_text(&pem) {
            prop_assert!(!key.is_shared_secret());
        }
    }

    /// A key set yields keys that have a name, never a shared secret.
    #[test]
    fn any_key_set_is_read(
        set in json(),
        kty in prop::sample::select(vec!["RSA", "EC", "OKP", "oct", "?"]),
        crv in prop::sample::select(vec!["P-256", "P-384", "Ed25519", "?"]),
        parts in prop::collection::vec("[A-Za-z0-9_=-]{0,90}", 5),
        odd in json(),
    ) {
        let entry = value!({
            "kid": "k", "kty": kty, "crv": crv, "use": "sig",
            "n": parts[0], "e": parts[1], "x": parts[2], "y": parts[3], "k": parts[4],
        });
        for keys in [set, odd.clone(), value!([odd, entry])] {
            let keys = signing_keys(Map::from_iter([("keys".to_owned(), keys)]));
            prop_assert!(keys.iter().all(|(kid, key)| !kid.is_empty() && !key.is_shared_secret()));
        }
    }
}
