// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which keys check which tokens, and keys fetched from an issuer.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rcgen::{KeyPair, PublicKeyData as _, RsaKeySize};
use serde_json::{json, Map, Value};

use super::super::*;
use super::{claims, clock, jwt_config, loopback, plain, serve, shared, token, KEY, NOW};
use crate::serverconfig::{AuthConfig, Secret};

fn options(algorithms: &[&str]) -> JwtOptions {
    JwtOptions {
        algorithms: algorithms.iter().map(|a| (*a).to_owned()).collect(),
        issuer: Some("provide-uterm".to_owned()),
        audience: Some("provide-uterm-server".to_owned()),
        leeway: 15.0,
        require: vec!["sub".to_owned(), "exp".to_owned()],
    }
}

fn rsa() -> KeyPair {
    KeyPair::generate_rsa_for(&rcgen::PKCS_RSA_SHA256, RsaKeySize::_2048).unwrap()
}

fn sign(key: &KeyPair, algorithm: Algorithm, kid: Option<&str>, changes: Value) -> String {
    let pem = key.serialize_pem();
    let key = match algorithm {
        Algorithm::ES256 | Algorithm::ES384 => EncodingKey::from_ec_pem(pem.as_bytes()),
        Algorithm::EdDSA => EncodingKey::from_ed_pem(pem.as_bytes()),
        _ => EncodingKey::from_rsa_pem(pem.as_bytes()),
    };
    let mut header = Header::new(algorithm);
    header.kid = kid.map(str::to_owned);
    encode(&header, &claims(changes), &key.unwrap()).unwrap()
}

#[test]
fn public_keys_as_pem() {
    let p256 = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let p384 = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
    let ed = KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
    let all = ["RS256", "RS512", "PS256", "ES256", "ES384", "EdDSA"];
    for (key, algorithms) in [
        (
            rsa(),
            vec![Algorithm::RS256, Algorithm::RS512, Algorithm::PS256],
        ),
        (p256, vec![Algorithm::ES256]),
        (p384, vec![Algorithm::ES384]),
        (ed, vec![Algorithm::EdDSA]),
    ] {
        let verifier = JwtVerifier::from_key_text(&key.public_key_pem()).unwrap();
        assert!(!verifier.is_shared_secret());
        for algorithm in algorithms {
            let token = sign(&key, algorithm, None, json!({}));
            assert!(
                verifier.decode(&token, &options(&all), NOW).is_ok(),
                "{algorithm:?}"
            );
            let error = verifier
                .decode(&token, &options(&["HS256"]), NOW)
                .unwrap_err();
            assert!(matches!(error, JwtError::InvalidAlgorithm(_)));
            let mut forged = token.clone();
            forged.truncate(token.len() - 8);
            assert!(verifier.decode(&forged, &options(&all), NOW).is_err());
        }
        let private = JwtVerifier::from_key_text(&key.serialize_pem());
        assert!(
            matches!(private, Err(JwtError::InvalidKey(_))),
            "a private key"
        );
    }
}

/// The classic forgery: an HS256 token signed with the public key's text.
#[test]
fn a_public_key_is_never_an_hmac_secret() {
    let key = rsa();
    let pem = key.public_key_pem();
    let forged = devidp::sign_hs256(&claims(json!({"roles": ["admin"]})), &pem);
    let verifier = JwtVerifier::from_key_text(&pem).unwrap();
    let error = verifier
        .decode(&forged, &options(&["HS256", "RS256"]), NOW)
        .unwrap_err();
    assert!(matches!(error, JwtError::InvalidKey(_)), "{error}");

    let jwk = json!({"kty": "RSA", "n": "x".repeat(40), "e": "AQAB"});
    for published in [
        jwk.to_string(),
        json!([jwk]).to_string(),
        json!({"keys": [jwk]}).to_string(),
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPublicKeyMaterial me@host".to_owned(),
        "-----BEGIN PUBLIC KEY-----\nbm90IGEga2V5\n-----END PUBLIC KEY-----".to_owned(),
    ] {
        let read = JwtVerifier::from_key_text(&published);
        assert!(matches!(read, Err(JwtError::InvalidKey(_))), "{published}");
    }
}

#[test]
fn weak_keys_are_refused() {
    // How long a secret has to be is for the server's start to say.
    for blank in ["", " ", &"\t".repeat(40)] {
        assert!(JwtVerifier::from_key_text(blank).is_err(), "{blank:?}");
    }
    let verifier = JwtVerifier::from_key_text("kkk").unwrap();
    assert!(verifier.is_shared_secret() && !format!("{verifier:?}").contains("kkk"));
    let modulus = |bytes: usize| URL_SAFE_NO_PAD.encode(vec![0xff; bytes]);
    let jwk = |n: String, e: &str| {
        let jwk = json!({"kty": "RSA", "kid": "k", "n": n, "e": e});
        JwtVerifier::from_jwk(jwk.as_object().unwrap())
    };
    assert!(jwk(modulus(256), "AQAB").is_some());
    assert!(jwk(modulus(128), "AQAB").is_none(), "1024 bits");
    assert!(jwk(modulus(1025), "AQAB").is_none());
    assert!(jwk(URL_SAFE_NO_PAD.encode(vec![0; 256]), "AQAB").is_none());
    assert!(jwk("!".to_owned(), "AQAB").is_none());
}

#[test]
fn an_oversized_exponent_does_not_panic() {
    let n = URL_SAFE_NO_PAD.encode(vec![0xff; 256]);
    let e = URL_SAFE_NO_PAD.encode(vec![0xff; 64]);
    let jwk = json!({"kty": "RSA", "n": n, "e": e});
    let verifier = JwtVerifier::from_jwk(jwk.as_object().unwrap()).unwrap();
    let token = sign(&rsa(), Algorithm::RS256, None, json!({}));
    let error = verifier
        .decode(&token, &options(&["RS256"]), NOW)
        .unwrap_err();
    assert_eq!(error, JwtError::InvalidSignature);
}

#[test]
fn odd_headers_are_refused() {
    let verifier = JwtVerifier::from_key_text(KEY).unwrap();
    let with_header = |header: Value| {
        let good = token(json!({}));
        let (_, rest) = good.split_once('.').unwrap();
        format!("{}.{rest}", URL_SAFE_NO_PAD.encode(header.to_string()))
    };
    let decode = |token: &str| {
        verifier
            .decode(token, &options(&["HS256"]), NOW)
            .unwrap_err()
    };
    for (header, message) in [
        (
            json!({"alg": "HS256", "kid": 5}),
            "Key ID header parameter must be a string",
        ),
        (
            json!({"alg": "HS256", "crit": ["exp"]}),
            "Unsupported critical extension",
        ),
        (
            json!({"alg": "HS256", "b64": false}),
            "Unsupported critical extension",
        ),
        (
            json!({"alg": "hs256"}),
            "The specified alg value is not allowed",
        ),
        (
            json!({"alg": ["HS256"]}),
            "The specified alg value is not allowed",
        ),
        (
            json!({"alg": "none"}),
            "The specified alg value is not allowed",
        ),
    ] {
        assert_eq!(
            decode(&with_header(header.clone())).to_string(),
            message,
            "{header}"
        );
    }
    assert_eq!(
        decode(&"a".repeat(MAX_TOKEN_BYTES + 1)).to_string(),
        "Token is too long"
    );
}

#[test]
fn numeric_dates_are_read_as_python_does() {
    let verifier = JwtVerifier::from_key_text(KEY).unwrap();
    let expires = |exp: Value| {
        let token = token(json!({"exp": exp}));
        verifier.decode(&token, &options(&["HS256"]), NOW).is_ok()
    };
    let huge: Value = serde_json::from_str(&format!("1{}", "0".repeat(400))).unwrap();
    for good in [
        json!(1.8e9),
        json!(" 1_800_000_000 "),
        json!("+1800000000"),
        huge,
    ] {
        assert!(expires(good.clone()), "{good}");
    }
    let infinite: Value = serde_json::from_str("1e999").unwrap();
    for bad in [
        json!("1.8e9"),
        json!("1__8"),
        json!(""),
        json!("inf"),
        json!([1]),
        json!(true),
        infinite,
    ] {
        assert!(!expires(bad.clone()), "{bad}");
    }
}

fn jwk(kid: &str, key: &KeyPair) -> Value {
    let provider = &jsonwebtoken::crypto::aws_lc::DEFAULT_PROVIDER;
    let der = key.subject_public_key_info();
    let (n, e) = (provider.key_utils.rsa_pub_components_from_public_key)(&der).unwrap();
    json!({
        "kty": "RSA", "kid": kid, "use": "sig", "alg": "RS256",
        "n": URL_SAFE_NO_PAD.encode(n), "e": URL_SAFE_NO_PAD.encode(e),
    })
}

type Set = Arc<Mutex<(u16, String)>>;

async fn issuer(keys: Value) -> (AuthConfig, Set, Arc<AtomicUsize>) {
    let set = Arc::new(Mutex::new((200, json!({"keys": keys}).to_string())));
    let fetches = Arc::new(AtomicUsize::new(0));
    let (served, count) = (set.clone(), fetches.clone());
    let url = serve(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        let (status, body) = served.lock().unwrap().clone();
        plain(status, &body)
    })
    .await;
    let auth = AuthConfig {
        jwt_jwks_url: Some(url),
        jwt_public_key_pem: Some(Secret::from(KEY)),
        jwt_algorithms: vec!["RS256".to_owned()],
        ..jwt_config()
    };
    (auth, set, fetches)
}

#[tokio::test]
async fn keys_from_an_issuer() {
    let (first, second) = (rsa(), rsa());
    let mut encryption = jwk("enc", &second);
    encryption["use"] = json!("enc");
    let (auth, set, fetches) = issuer(json!([jwk("one", &first), encryption, 5, {"kty": "oct", "kid": "sym", "k": URL_SAFE_NO_PAD.encode(KEY)}])).await;
    let clock = clock();
    let provider = LocalIdentityProvider::new(auth, None, loopback(), shared(&clock), None);
    let read = |key: &KeyPair, kid: Option<&str>| {
        let token = sign(key, Algorithm::RS256, kid, json!({}));
        let provider = &provider;
        async move {
            provider
                .principal_from_jwt(&token)
                .await
                .map(|p| p.subject_id)
        }
    };
    // A token without a key id costs no fetch.
    assert!(matches!(read(&first, None).await, Err(JwtError::Jwks(_))));
    assert_eq!(fetches.load(Ordering::SeqCst), 0);
    assert_eq!(read(&first, Some("one")).await.as_deref(), Ok("user-1"));
    assert_eq!(
        read(&second, Some("one")).await,
        Err(JwtError::InvalidSignature)
    );
    // Neither an unknown key id, nor one not for signing, causes a fetch now.
    for kid in ["two", "enc", "sym"] {
        assert!(
            matches!(read(&second, Some(kid)).await, Err(JwtError::Jwks(_))),
            "{kid}"
        );
    }
    assert_eq!(fetches.load(Ordering::SeqCst), 1);
    // The issuer changes its key; the new id is looked up after the cooldown.
    set.lock().unwrap().1 = json!({"keys": [jwk("two", &second)]}).to_string();
    clock.set_monotonic(31.0);
    assert_eq!(read(&second, Some("two")).await.as_deref(), Ok("user-1"));
    assert!(read(&first, Some("one")).await.is_err());
    assert_eq!(fetches.load(Ordering::SeqCst), 2);
    // An outage does not matter until the set is too old.
    set.lock().unwrap().0 = 500;
    clock.set_monotonic(330.0);
    assert!(read(&second, Some("two")).await.is_ok());
    clock.set_monotonic(332.0);
    let error = read(&second, Some("two")).await.unwrap_err().to_string();
    assert!(error.contains("HTTP status 500"), "{error}");
    let error = read(&second, Some("two")).await.unwrap_err().to_string();
    assert!(error.contains("a moment ago"), "{error}");
    assert_eq!(fetches.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn unusable_key_sets() {
    let key = rsa();
    let token = sign(&key, Algorithm::RS256, Some("one"), json!({}));
    let huge = format!("{{\"keys\":[],\"x\":\"{}\"}}", "x".repeat(1 << 20));
    for (status, body, message) in [
        (200, "[]".to_owned(), "did not return a JSON object"),
        (200, "{".to_owned(), "Fail to fetch data"),
        (200, "{}".to_owned(), "did not contain any signing keys"),
        (200, huge, "too large"),
        (302, String::new(), "HTTP status 302"),
        (404, String::new(), "HTTP status 404"),
    ] {
        let (auth, set, _) = issuer(json!([])).await;
        *set.lock().unwrap() = (status, body);
        let provider = LocalIdentityProvider::new(auth, None, loopback(), clock(), None);
        let error = provider
            .principal_from_jwt(&token)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{error}");
        assert!(!error.contains("127.0.0.1"), "{error}");
    }
}

#[test]
fn token_encoding_is_canonical() {
    let claims: Map<String, Value> = claims(json!({"sub": "é"}));
    let token = devidp::sign_hs256(&claims, KEY);
    let verifier = JwtVerifier::from_key_text(KEY).unwrap();
    let read = |token: &str| verifier.decode(token, &options(&["HS256"]), NOW);
    assert_eq!(read(&token).unwrap(), claims);
    let padded = token.split('.').map(|part| {
        let missing = (4 - part.len() % 4) % 4;
        format!("{part}{}", "=".repeat(missing))
    });
    let padded = padded.collect::<Vec<_>>().join(".");
    // The padding is part of what is signed.
    assert_eq!(
        read(&padded),
        if padded.split('.').take(2).any(|p| p.ends_with('=')) {
            Err(JwtError::InvalidSignature)
        } else {
            Ok(claims)
        }
    );
    let error = read(&format!("{token}==")).unwrap_err();
    assert_eq!(error.to_string(), "Invalid crypto padding");
}

/// A P-521 key has no algorithm here, and is not taken for one that has.
#[test]
fn an_unsupported_curve_is_refused() {
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P521_SHA512).unwrap();
    let read = JwtVerifier::from_key_text(&key.public_key_pem());
    assert!(matches!(read, Err(JwtError::InvalidKey(_))), "{read:?}");
}

#[test]
fn elliptic_keys_in_a_set() {
    let encode = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
    for (kind, curve, algorithm) in [
        (&rcgen::PKCS_ECDSA_P256_SHA256, "P-256", Algorithm::ES256),
        (&rcgen::PKCS_ECDSA_P384_SHA384, "P-384", Algorithm::ES384),
        (&rcgen::PKCS_ED25519, "Ed25519", Algorithm::EdDSA),
    ] {
        let key = KeyPair::generate_for(kind).unwrap();
        let raw = key.public_key_raw();
        let jwk = if algorithm == Algorithm::EdDSA {
            json!({"kty": "OKP", "crv": curve, "x": encode(raw)})
        } else {
            let (x, y) = raw[1..].split_at(raw.len() / 2);
            json!({"kty": "EC", "crv": curve, "x": encode(x), "y": encode(y)})
        };
        let verifier = JwtVerifier::from_jwk(jwk.as_object().unwrap()).expect(curve);
        let token = sign(&key, algorithm, None, json!({}));
        let read = verifier.decode(&token, &options(&["ES256", "ES384", "EdDSA"]), NOW);
        assert!(read.is_ok(), "{curve}");
    }
}

/// A set is good for less than its lifespan, not for all of it.
#[tokio::test]
async fn a_set_is_fetched_again_when_its_time_is_up() {
    let key = rsa();
    let (auth, _, fetches) = issuer(json!([jwk("one", &key)])).await;
    let clock = clock();
    let provider = LocalIdentityProvider::new(auth, None, loopback(), shared(&clock), None);
    let token = sign(&key, Algorithm::RS256, Some("one"), json!({}));
    for (now, fetched) in [(1000.0, 1), (1299.0, 1), (1300.0, 2)] {
        clock.set_monotonic(now);
        assert!(provider.principal_from_jwt(&token).await.is_ok());
        assert_eq!(fetches.load(Ordering::SeqCst), fetched, "{now}");
    }
}

/// The leeway counts to the second, on the side of the token.
#[test]
fn a_token_is_good_from_nbf_until_before_exp() {
    let verifier = JwtVerifier::from_key_text(KEY).unwrap();
    let mut options = options(&["HS256"]);
    options.leeway = 10.0;
    for (name, value, verdict) in [
        ("iat", json!(1010), Ok(())),
        ("iat", json!(1011), Err(JwtError::Immature("iat"))),
        ("nbf", json!(995), Ok(())),
        ("nbf", json!(1010), Ok(())),
        ("nbf", json!(1011), Err(JwtError::Immature("nbf"))),
        ("exp", json!(991), Ok(())),
        ("exp", json!(990), Err(JwtError::Expired)),
        // The reference reads `true` as 1, a second into 1970.
        ("nbf", json!(true), Ok(())),
        ("exp", json!(true), Err(JwtError::Expired)),
    ] {
        let mut changes = Map::from_iter([("iat".to_owned(), json!(1000))]);
        changes.insert("exp".to_owned(), json!(2000));
        changes.insert(name.to_owned(), value.clone());
        let read = verifier.decode(&token(Value::Object(changes)), &options, 1000.0);
        assert_eq!(read.map(drop), verdict, "{name} {value}");
    }
}

#[test]
fn an_openssh_key_checks_what_its_owner_signed() {
    use russh::keys::ssh_key::EcdsaCurve::{NistP256, NistP384, NistP521};
    use russh::keys::{key::safe_rng, Algorithm as Kind, PrivateKey};

    let new = |kind| PrivateKey::random(&mut safe_rng(), kind).unwrap();
    for (kind, algorithm) in [
        (Kind::Ed25519, Algorithm::EdDSA),
        (Kind::Ecdsa { curve: NistP256 }, Algorithm::ES256),
        (Kind::Ecdsa { curve: NistP384 }, Algorithm::ES384),
    ] {
        let text = new(kind).public_key().to_openssh().unwrap();
        let verifier = JwtVerifier::from_key_text(&format!("{text} me@host\n")).unwrap();
        assert!(!verifier.is_shared_secret());
        assert_eq!(verifier.algorithms(), [algorithm], "{text}");
        // As the reference has it, nothing may come before.
        assert!(JwtVerifier::from_key_text(&format!(" {text}")).is_err());
    }
    let text = new(Kind::Ecdsa { curve: NistP521 })
        .public_key()
        .to_openssh();
    assert!(JwtVerifier::from_key_text(&text.unwrap()).is_err());
}

/// What the reference takes for public text, and what may well be a secret.
#[test]
fn public_text_is_told_from_secrets() {
    let is_public = super::super::keytext::is_public_key_text;
    for text in [
        "-----BEGIN PUBLIC KEY-----",
        "x\n-----BEGIN RSA",
        "---- BEGIN SSH2 PUBLIC KEY ----",
        "ssh-rsa AAAA",
        "\n \x1cssh-dss\tAAAA",
        "ssh-ed25519\nAAAA",
        "ecdsa-sha2-nistp256 AAAA",
        "sk-ssh-ed25519@openssh.com AAAA",
        "sk-ecdsa-sha2-nistp256@openssh.com AAAA",
    ] {
        assert!(is_public(text), "{text:?}");
    }
    for text in [
        "",
        "ssh-rsa",
        "ssh-rsaAAAA of a phrase",
        "my ssh-rsa AAAA",
        "ssh-keys are not secrets",
        "ecdsa-sha2-nistp AAAA",
        "ecdsa-sha2-nistp2x AAAA",
        "sk-ssh- AAAA",
        "sk-ecdsa- AAAA",
        "sk-other AAAA",
        "--- BEGIN ",
        "-----BEGINNING",
    ] {
        assert!(!is_public(text), "{text:?}");
    }
}

#[test]
fn a_certificate_is_no_key() {
    let key = rsa();
    let certificate = rcgen::CertificateParams::default()
        .self_signed(&key)
        .unwrap();
    for text in [certificate.pem(), format!("mine:\n{}", certificate.pem())] {
        assert!(JwtVerifier::from_key_text(&text).is_err(), "{text}");
    }
    let both = format!("{}{}", key.public_key_pem(), certificate.pem());
    assert!(
        JwtVerifier::from_key_text(&both).is_ok(),
        "the key comes first"
    );
}
