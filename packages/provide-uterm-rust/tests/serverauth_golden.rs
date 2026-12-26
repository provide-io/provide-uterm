// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the vectors captured from the Python server's authentication.

#![cfg(test)]

use std::collections::BTreeSet;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use provide_uterm::hub::ManualClock;
use provide_uterm::serverauth::{
    assert_connector_target_allowed, assert_ip_allowed, assert_webhook_target_allowed,
    build_webhook_signature, canonical_tenant_id, extract_bearer_token, filter_known_roles,
    resolve_security_headers, setup_dev_idp, verify_webhook_signature, ApiKeyStore, AuthRequest,
    AuthorizationProvider, Capability, DevIdpOptions, Egress, EgressError, JwtError, JwtOptions,
    JwtVerifier, LocalAuthorizationProvider, LocalIdentityProvider, Principal, Resolver, Role,
    SystemResolver, EGRESS_DNS_TTL_S, EGRESS_RESOLVE_TIMEOUT_S, WEBHOOK_SIGNATURE_MAX_AGE_S,
};
use provide_uterm::serverconfig::{
    AuthConfig, ConfigValue, ConnectorTypes, Secret, SecurityConfig, SecurityMode,
    SessionDefinition,
};
use serde_json::{json, Map, Value};

/// When the JWT vectors are read: after the issue dates and before the expiry
/// dates in them.
const NOW: f64 = 1_700_000_000.0;

fn read(path: &str) -> Value {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    serde_json::from_str(&std::fs::read_to_string(format!("{root}/{path}")).unwrap()).unwrap()
}

fn golden(name: &str) -> Value {
    read(&format!("provide-uterm-ts/testdata/{name}_golden.json"))
}

fn cases<'a>(golden: &'a Value, key: &str) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert!(!cases.is_empty(), "{key}");
    cases
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    let items = value.as_array().unwrap().iter();
    items.map(|item| text(item).to_owned()).collect()
}

fn names(roles: &BTreeSet<Role>) -> Vec<&'static str> {
    let mut names: Vec<_> = roles.iter().map(|role| role.as_str()).collect();
    names.sort_unstable();
    names
}

fn clock(now: f64) -> Arc<ManualClock> {
    let clock = ManualClock::new(now);
    clock.set_step(0.0);
    Arc::new(clock)
}

#[test]
fn roles_and_tenants() {
    let golden = golden("serverauth");
    let mut replayed = 0;
    for case in cases(&golden, "roles") {
        // Nothing but a list of names fits the filter here. What an identity
        // webhook may send instead is refused: `webhookanswers`.
        let input = case["input"].as_array().map(|input| input.iter());
        let input = input.map(|input| input.map(Value::as_str).collect::<Option<Vec<_>>>());
        if let Some(input) = input.flatten() {
            let roles = filter_known_roles(input);
            assert_eq!(json!(names(&roles)), case["resolved"], "{}", case["name"]);
            replayed += 1;
        }
    }
    assert_eq!((replayed, cases(&golden, "roles").len()), (11, 14));
    for case in cases(&golden, "tenants") {
        let tenant = canonical_tenant_id(case["input"].as_str().unwrap_or_default());
        assert_eq!(json!(tenant), case["canonical"], "{}", case["name"]);
    }
}

#[test]
fn webhook_signatures() {
    let golden = golden("serverauth");
    let (secret, at) = (text(&golden["secret"]), text(&golden["timestamp"]));
    let now = golden["now"].as_f64().unwrap();
    assert_eq!(
        golden["max_age_s"].as_f64(),
        Some(WEBHOOK_SIGNATURE_MAX_AGE_S)
    );
    for case in cases(&golden, "signatures") {
        let body: Vec<u8> = serde_json::from_value(case["body"].clone()).unwrap();
        let signature = build_webhook_signature(text(&case["secret"]), &body, at);
        assert_eq!(signature, text(&case["signature"]), "{}", case["name"]);
        let verified = verify_webhook_signature(secret, &body, Some(&signature), Some(at), now);
        assert_eq!(json!(verified), case["verifies"]);
    }

    let body = br#"{"decision":"allow"}"#;
    let good = build_webhook_signature(secret, body, at);
    let bare = good.strip_prefix("sha256=").unwrap();
    let soon = build_webhook_signature(secret, body, "soon");
    let blank = build_webhook_signature("   ", body, at);
    let earlier = build_webhook_signature(secret, body, "1699999999");
    let verify = |secret: &str, body: &[u8], signature: &str, at: &str, now: f64| {
        verify_webhook_signature(secret, body, Some(signature), Some(at), now)
    };
    let of = |signature: &str| verify(secret, body, signature, at, now);
    let checks = [
        ("accepts a good signature", of(&good)),
        ("accepts it without the prefix", of(bare)),
        ("accepts a mixed-case prefix", of(&format!("SHA256={bare}"))),
        ("accepts a padded signature", of(&format!("  {good}  "))),
        (
            "accepts one at the edge of the window",
            verify(secret, body, &good, at, now + 300.0),
        ),
        ("refuses no secret", verify("", body, &good, at, now)),
        ("refuses an empty secret", verify("", body, &good, at, now)),
        (
            "refuses a whitespace secret",
            verify("   ", body, &good, at, now),
        ),
        (
            "refuses no signature",
            verify_webhook_signature(secret, body, None, Some(at), now),
        ),
        ("refuses an empty signature", of("")),
        ("refuses a bare prefix", of("sha256=")),
        (
            "refuses no timestamp",
            verify_webhook_signature(secret, body, Some(&good), None, now),
        ),
        (
            "refuses a timestamp that is not a number",
            verify(secret, body, &good, "soon", now),
        ),
        (
            "refuses a whitespace timestamp",
            verify(secret, body, &good, "   ", now),
        ),
        (
            "refuses a changed body",
            verify(secret, br#"{"decision":"deny"}"#, &good, at, now),
        ),
        (
            "refuses a wrong secret",
            verify("other", body, &good, at, now),
        ),
        (
            "refuses a stale timestamp",
            verify(secret, body, &good, at, now + 301.0),
        ),
        (
            "refuses a timestamp from the future",
            verify(secret, body, &good, at, now - 301.0),
        ),
        (
            "refuses a signature made with a whitespace secret",
            verify("   ", body, &blank, at, now),
        ),
        (
            "refuses a signature made with a timestamp that is not a number",
            verify(secret, body, &soon, "soon", now),
        ),
        (
            "refuses a padded timestamp header",
            verify(secret, body, &good, &format!(" {at} "), now),
        ),
        ("refuses a short signature", of("sha256=abc")),
        ("refuses a signature for another timestamp", of(&earlier)),
    ];
    let expected = golden["verification"].as_object().unwrap();
    assert_eq!(checks.len(), expected.len());
    for (name, accepted) in checks {
        assert_eq!(json!(accepted), expected[name], "{name}");
    }

    let early = build_webhook_signature(secret, b"0.body", "17000000");
    let late = build_webhook_signature(secret, b"body", "17000000.0");
    assert_eq!(
        json!(early == late),
        golden["ambiguity"]["signatures_collide"]
    );
    let crossed = verify(secret, b"body", &early, "17000000.0", 17_000_000.0);
    assert_eq!(json!(crossed), golden["ambiguity"]["cross_verifies"]);
}

/// The Go package's own corpus.
#[tokio::test]
async fn go_parity() {
    let golden = read("provide-uterm-go/serverauth/testdata/parity_goldens.json");
    for case in cases(&golden, "hmac_cases") {
        let body = text(&case["body_utf8"]).as_bytes();
        let signature =
            build_webhook_signature(text(&case["secret"]), body, text(&case["timestamp"]));
        assert_eq!(signature, text(&case["signature"]));
    }
    let jwt = &golden["jwt_hs256"];
    let auth = AuthConfig {
        mode: "jwt".to_owned(),
        jwt_public_key_pem: Some(Secret::from(text(&jwt["secret"]))),
        jwt_algorithms: vec!["HS256".to_owned()],
        jwt_issuer: text(&jwt["issuer"]).to_owned(),
        jwt_audience: text(&jwt["audience"]).to_owned(),
        ..AuthConfig::default()
    };
    let provider = LocalIdentityProvider::new(
        auth,
        None,
        Egress::direct(Arc::new(SystemResolver)),
        clock(NOW),
        None,
    );
    let principal = provider
        .principal_from_jwt(text(&jwt["token"]))
        .await
        .unwrap();
    assert_eq!(principal.subject_id, text(&jwt["sub"]));
    let sorted = |value: &Value| strings(value).into_iter().collect::<BTreeSet<_>>();
    let roles: BTreeSet<_> = principal
        .roles
        .iter()
        .map(|r| r.as_str().to_owned())
        .collect();
    assert_eq!(roles, sorted(&jwt["expected_roles"]));
    assert_eq!(principal.scopes, sorted(&jwt["expected_scopes"]));
}

#[test]
fn api_keys() {
    let golden = golden("serverauth");
    let expected = &golden["api_keys"];
    let clock = clock(NOW);
    let store = ApiKeyStore::new(clock.clone());
    let scopes = BTreeSet::from(["operator".to_owned()]);
    let (raw, key) = store.create("ci", scopes, None).unwrap();
    let (other, plain) = store.create("laptop", BTreeSet::new(), None).unwrap();
    let dead = store.create("dead", BTreeSet::new(), None).unwrap();
    let found = store.revoke(&dead.1.key_id);
    let living = store.create("living", BTreeSet::new(), Some(3600)).unwrap();
    let accepts = |raw: &Secret| store.validate(raw.expose()).is_some();
    let tenants = ApiKeyStore::new(clock.clone());
    let make = |tenant: &str| tenants.create_for_tenant(tenant, "ci", BTreeSet::new(), None);
    let (acme, globex) = (make("acme").unwrap().1, make("  globex  ").unwrap().1);
    let listed = |tenant: &str| {
        let keys = tenants.list_keys_for_tenant(tenant);
        keys.into_iter().map(|key| key.name).collect::<Vec<_>>()
    };
    let refused = |tenant: &str| make(tenant).unwrap_err().to_string();
    let mut facts = Map::from_iter(
        [
            ("raw_key_length", json!(raw.expose().len())),
            ("key_id_length", json!(key.key_id.len())),
            (
                "raw_key_is_not_stored",
                json!(!format!("{key:?}").contains(raw.expose())),
            ),
            ("keys_are_distinct", json!(raw != other)),
            ("validates_its_own_key", json!(accepts(&raw))),
            (
                "records_last_used",
                json!(store.validate(raw.expose()).unwrap().last_used_at.is_some()),
            ),
            (
                "refuses an unknown key",
                json!(store.validate("not-a-key").is_none()),
            ),
            ("default_tenant_is_empty", json!(key.tenant_id)),
            ("default_scopes_empty", json!(plain.scopes)),
            ("scopes_kept", json!(key.scopes)),
            ("revoke_reports_found", json!(found)),
            ("revoke_reports_unknown", json!(store.revoke("nope"))),
            ("revoked_key_is_refused", json!(!accepts(&dead.0))),
            ("living_key_is_accepted", json!(accepts(&living.0))),
            (
                "expiry_is_in_the_future",
                json!(living.1.expires_at.unwrap() > NOW),
            ),
            ("no_expiry_by_default", json!(key.expires_at.is_none())),
            ("tenant_is_canonical", json!(acme.tenant_id)),
            ("padded_tenant_is_trimmed", json!(globex.tenant_id)),
            ("invalid_tenant_refused", json!(refused("-bad"))),
            ("empty_tenant_refused", json!(refused(""))),
            ("lists_only_its_own", json!(listed("acme"))),
            ("lists_nothing_for_an_invalid_tenant", json!(listed("-bad"))),
            (
                "lists_nothing_for_an_unknown_tenant",
                json!(listed("nobody")),
            ),
            (
                "revokes_only_its_own",
                json!(tenants.revoke_for_tenant(&acme.key_id, "globex")),
            ),
            (
                "revokes_its_own",
                json!(tenants.revoke_for_tenant(&acme.key_id, "acme")),
            ),
            ("revoked_key_leaves_the_listing", json!(listed("acme"))),
            (
                "revoke_for_an_invalid_tenant",
                json!(tenants.revoke_for_tenant(&acme.key_id, "-bad")),
            ),
            (
                "revoke_an_unknown_key",
                json!(tenants.revoke_for_tenant("nope", "acme")),
            ),
        ]
        .map(|(name, value)| (name.to_owned(), value)),
    );
    let flat = tenants.create("flat", BTreeSet::new(), None).unwrap().1;
    let revoke_flat = |tenant: &str| json!(tenants.revoke_for_tenant(&flat.key_id, tenant));
    facts.insert(
        "invalid_tenant_cannot_revoke_a_flat_key".to_owned(),
        revoke_flat("-bad"),
    );
    facts.insert(
        "empty_tenant_cannot_revoke_a_flat_key".to_owned(),
        revoke_flat(""),
    );
    facts.insert(
        "list_keys_counts_everything".to_owned(),
        json!(tenants.list_keys().len()),
    );
    clock.set_wall(NOW + 3601.0);
    facts.insert(
        "expired_key_is_refused".to_owned(),
        json!(!accepts(&living.0)),
    );
    // The digest is private here, so the two facts about it have no form.
    assert_eq!(facts.len() + 2, expected.as_object().unwrap().len());
    for (name, value) in facts {
        assert_eq!(value, expected[&name], "{name}");
    }
}

/// The exception `PyJWT` or the reference raises for an error.
fn error_type(error: &JwtError) -> &'static str {
    match error {
        JwtError::Decode(_) => "DecodeError",
        JwtError::InvalidAlgorithm(_) => "InvalidAlgorithmError",
        JwtError::InvalidKey(_) => "InvalidKeyError",
        JwtError::InvalidSignature => "InvalidSignatureError",
        JwtError::MissingClaim(_) => "MissingRequiredClaimError",
        JwtError::Expired => "ExpiredSignatureError",
        JwtError::Immature(_) => "ImmatureSignatureError",
        JwtError::InvalidIssuedAt => "InvalidIssuedAtError",
        JwtError::InvalidIssuer(_) => "InvalidIssuerError",
        JwtError::InvalidAudience(_) => "InvalidAudienceError",
        JwtError::Claim(_) | JwtError::NoKey => "ValueError",
        other => panic!("{other}"),
    }
}

fn refusal(error: &JwtError) -> Value {
    json!({"accepted": false, "error_type": error_type(error), "error": error.to_string()})
}

#[tokio::test]
async fn jwt_vectors() {
    let golden = golden("serverjwt");
    let all = cases(&golden, "vectors")
        .iter()
        .chain(cases(&golden, "edge_vectors"));
    let mut count = 0;
    for case in all {
        let mut auth = AuthConfig {
            mode: "jwt".to_owned(),
            jwt_public_key_pem: Some(Secret::from(text(&golden["secret"]))),
            jwt_algorithms: vec!["HS256".to_owned()],
            jwt_issuer: text(&golden["issuer"]).to_owned(),
            jwt_audience: text(&golden["audience"]).to_owned(),
            clock_skew_seconds: golden["clock_skew_seconds"].as_i64().unwrap(),
            ..AuthConfig::default()
        };
        if case["name"] == "no_key_configured" {
            auth.jwt_public_key_pem = None;
        }
        for (name, value) in case
            .get("settings")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            match name.as_str() {
                "jwt_algorithms" => auth.jwt_algorithms = strings(value),
                "clock_skew_seconds" => auth.clock_skew_seconds = value.as_i64().unwrap(),
                "jwt_roles_claim" => text(value).clone_into(&mut auth.jwt_roles_claim),
                "jwt_scopes_claim" => text(value).clone_into(&mut auth.jwt_scopes_claim),
                "jwt_tenant_claim" => text(value).clone_into(&mut auth.jwt_tenant_claim),
                other => panic!("{other}"),
            }
        }
        let provider = LocalIdentityProvider::new(
            auth,
            None,
            Egress::direct(Arc::new(SystemResolver)),
            clock(NOW),
            None,
        );
        let result = match provider.principal_from_jwt(text(&case["token"])).await {
            Ok(principal) => json!({
                "accepted": true,
                "subject_id": principal.subject_id,
                "tenant_id": principal.tenant_id,
                "roles": names(&principal.roles),
                "scopes": principal.scopes,
            }),
            Err(error) => refusal(&error),
        };
        assert_eq!(result, case["result"], "{}", case["name"]);
        count += 1;
    }
    assert_eq!(count, 60);
}

#[test]
fn jwt_decoding() {
    let golden = golden("serverjwt");
    let verifier = JwtVerifier::from_key_text(text(&golden["secret"])).unwrap();
    for case in cases(&golden, "decode_vectors") {
        let args = &case["args"];
        let options = JwtOptions {
            algorithms: strings(&args["algorithms"]),
            issuer: args["issuer"].as_str().map(str::to_owned),
            audience: args["audience"].as_str().map(str::to_owned),
            leeway: args["leeway"].as_f64().unwrap(),
            require: args
                .get("require")
                .map_or_else(|| vec!["sub".into(), "exp".into()], strings),
        };
        let now = args.get("now").and_then(Value::as_f64).unwrap_or(NOW);
        let result = match verifier.decode(text(&case["token"]), &options, now) {
            Ok(claims) => json!({"accepted": true, "claims": claims}),
            Err(error) => refusal(&error),
        };
        assert_eq!(result, case["result"], "{}", case["name"]);
    }
    for case in cases(&golden, "bearer_headers") {
        let request = AuthRequest::default().with_header("Authorization", text(&case["header"]));
        assert_eq!(
            json!(extract_bearer_token(&request)),
            case["token"],
            "{case}"
        );
    }
}

#[tokio::test]
async fn development_tokens() {
    let golden = golden("serverjwt");
    let dir = tempfile::tempdir().unwrap();
    for case in cases(&golden, "dev_idp") {
        let config = ConfigValue::from(&case["config"]);
        let mut auth = AuthConfig::from_value(&config).unwrap();
        auth.mode = "dev_token".to_owned();
        let mut options = DevIdpOptions {
            token_path: Some(dir.path().join("token")),
            clock: clock(NOW),
            ..DevIdpOptions::default()
        };
        for (name, value) in case["options"].as_object().unwrap() {
            match name.as_str() {
                "subject" => options.subject = text(value).to_owned(),
                "roles" => options.roles = strings(value),
                "tenant" => options.tenant = Some(text(value).to_owned()),
                "ttl_s" => options.ttl_s = value.as_u64().unwrap(),
                other => panic!("{other}"),
            }
        }
        let token = setup_dev_idp(&mut auth, &options).unwrap();
        let provider = LocalIdentityProvider::new(
            auth.clone(),
            None,
            Egress::direct(Arc::new(SystemResolver)),
            clock(NOW),
            None,
        );
        let mut claims = provider
            .principal_from_jwt(token.expose())
            .await
            .unwrap()
            .claims;
        let mut number = |name: &str| claims.shift_remove(name).unwrap().as_u64().unwrap();
        let ttl_s = number("exp") - number("iat");
        let worker = auth.worker_bearer_token.as_ref().unwrap().expose();
        let worker = if case["config"].get("worker_bearer_token").is_some() {
            json!(worker)
        } else {
            json!(worker.len())
        };
        let result = json!({
            "claim_order": claims.keys().collect::<Vec<_>>(),
            "claims": claims,
            "ttl_s": ttl_s,
            "auth": {
                "mode": auth.mode,
                "jwt_algorithms": auth.jwt_algorithms,
                "jwt_issuer": auth.jwt_issuer,
                "jwt_audience": auth.jwt_audience,
                "secret_length": auth.jwt_public_key_pem.unwrap().expose().len(),
                "worker_bearer_token": worker,
            },
            "verifies_against_the_configured_key": true,
        });
        assert_eq!(result, case["result"], "{}", case["name"]);
    }
}

fn session(case: &Value) -> SessionDefinition {
    let mut case = case.clone();
    case.as_object_mut().unwrap().shift_remove("name");
    SessionDefinition::from_value(&ConfigValue::from(&case), &ConnectorTypes::default()).unwrap()
}

#[tokio::test]
async fn authorization() {
    let golden = golden("serverauthz");
    let rules = LocalAuthorizationProvider;
    let named = |capabilities: BTreeSet<Capability>| {
        let mut names: Vec<_> = capabilities.iter().map(|c| c.as_str()).collect();
        names.sort_unstable();
        json!(names)
    };
    for role in Role::ALL {
        let principal = Principal::new("p", [role]);
        let expected = &golden["role_capabilities"][role.as_str()];
        assert_eq!(named(rules.capabilities_for(&principal).await), *expected);
    }
    for case in cases(&golden, "principals") {
        let roles = strings(&case["roles"]);
        let mut principal = Principal::new(
            text(&case["subject_id"]),
            roles.iter().map(|role| Role::parse(role).unwrap()),
        );
        principal.scopes = strings(&case["scopes"]).into_iter().collect();
        principal.admin_session_scope = case
            .get("admin_session_scope")
            .and_then(Value::as_str)
            .map(str::to_owned);
        assert_eq!(
            named(rules.capabilities_for(&principal).await),
            case["capabilities"]
        );
        assert_eq!(
            json!(rules.is_admin(&principal).await),
            case["is_admin"],
            "{case}"
        );
        for one in cases(&golden, "sessions") {
            let (name, session) = (text(&one["name"]), session(one));
            let reads = rules.can_read_session(&principal, &session).await;
            assert_eq!(
                json!(reads),
                case["can_read_session"][name],
                "{} {name}",
                case["name"]
            );
            let owns = rules.is_owner(&principal, &session).await;
            assert_eq!(
                json!(owns),
                case["is_owner"][name],
                "{} {name}",
                case["name"]
            );
        }
    }
}

/// The names of the generator's `RESOLVE_CASES`.
struct Recorded;

#[async_trait]
impl Resolver for Recorded {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        let addresses: &[&str] = match host {
            "example.org" | "policy.example.org" => &["93.184.216.34"],
            "metadata.example" => &["169.254.169.254"],
            "mixed.example" => &["93.184.216.34", "169.254.169.254"],
            "internal.example" => &["10.0.0.1"],
            "wrapped.example" => &["64:ff9b::169.254.169.254"],
            "empty.example" => &[],
            _ => return Err(io::Error::other("cannot resolve")),
        };
        Ok(addresses.iter().map(|ip| ip.parse().unwrap()).collect())
    }
}

fn message(result: Result<(), EgressError>) -> Value {
    json!(result.err().map(|error| error.to_string()))
}

#[tokio::test]
async fn egress() {
    let golden = golden("egress");
    assert_eq!(golden["dns_ttl_s"].as_f64(), Some(EGRESS_DNS_TTL_S));
    assert_eq!(golden["resolve_timeout_s"], json!(5.0));
    assert_eq!(EGRESS_RESOLVE_TIMEOUT_S, 5);
    for case in cases(&golden, "literals") {
        let ip = text(&case["input"]);
        assert_eq!(
            message(assert_ip_allowed(ip, false)),
            case["permissive"],
            "{ip}"
        );
        assert_eq!(message(assert_ip_allowed(ip, true)), case["strict"], "{ip}");
    }
    for case in cases(&golden, "targets") {
        let host = text(&case["host"]);
        for (strict, field) in [(false, "permissive"), (true, "strict")] {
            let checked = assert_connector_target_allowed(host, strict, &Recorded).await;
            assert_eq!(message(checked), case[field], "{host}");
        }
    }
    let egress = Egress::direct(Arc::new(Recorded));
    assert_eq!(cases(&golden, "webhooks").len(), 11);
    for case in cases(&golden, "webhooks") {
        let checked = assert_webhook_target_allowed(text(&case["url"]), &egress).await;
        assert_eq!(message(checked), case["blocked"], "{}", case["name"]);
    }
    for url in [
        "policy.example.org/decide",
        "https:policy.example.org/decide",
        "https://",
        "https://?q",
        "https://user@/decide",
        "https:/\\policy.example.org/",
    ] {
        let refused = assert_webhook_target_allowed(url, &egress).await;
        let refused = refused.unwrap_err().to_string();
        assert!(refused.ends_with(" has no host"), "{url}: {refused}");
    }
    for ip in cases(&golden, "metadata_ips") {
        assert!(assert_ip_allowed(text(ip), false).is_err());
    }
    let error = assert_ip_allowed("not-an-ip", true).unwrap_err();
    assert!(matches!(error, EgressError::NotAnAddress(_)));
}

#[test]
fn security_headers() {
    let golden = golden("securityheaders");
    let resolved = |config: &SecurityConfig| {
        let headers = resolve_security_headers(config).into_iter();
        json!(headers
            .map(|(name, value)| json!([name, value]))
            .collect::<Vec<_>>())
    };
    assert_eq!(
        resolved(&SecurityConfig::default()),
        golden["schema_default"]
    );
    let mut count = 0;
    for case in cases(&golden, "resolved") {
        let mode = match text(&case["mode"]) {
            "strict" => SecurityMode::Strict,
            // The other cases hold a mode the schema refuses, read as this.
            _ => SecurityMode::Dev,
        };
        let mut config = SecurityConfig {
            mode,
            ..SecurityConfig::default()
        };
        for (name, value) in case["overrides"].as_object().unwrap() {
            let value = Some(text(value).to_owned());
            match name.as_str() {
                "csp" => config.csp = value,
                "hsts" => config.hsts = value,
                "x_frame_options" => config.x_frame_options = value,
                "x_content_type_options" => config.x_content_type_options = value,
                "referrer_policy" => config.referrer_policy = value,
                "permissions_policy" => config.permissions_policy = value,
                other => panic!("{other}"),
            }
        }
        assert_eq!(resolved(&config), case["headers"], "{}", case["name"]);
        count += 1;
    }
    assert_eq!(count, 15);
}
