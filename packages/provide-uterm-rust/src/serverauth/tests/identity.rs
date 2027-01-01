// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! API keys, headers and JWT claims as credentials.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::{HeaderMap, HeaderValue};
use proptest::prelude::*;
use serde_json::{json, Map, Value};

use super::super::*;
use super::{
    claims, clock, jwt_config, loopback, names, recorder, session_named, shared, token, NOW, NOW_S,
};
use crate::pycompat::loads;
use crate::serverconfig::{AuthConfig, Secret};

fn header_config() -> AuthConfig {
    AuthConfig {
        mode: "header".to_owned(),
        principal_header: "x-uterm-principal".to_owned(),
        role_header: "x-uterm-role".to_owned(),
        tenant_header: "x-uterm-tenant".to_owned(),
        principal_cookie: "uterm_principal".to_owned(),
        role_cookie: "uterm_role".to_owned(),
        tenant_cookie: "uterm_tenant".to_owned(),
        ..AuthConfig::default()
    }
}

fn provider(auth: AuthConfig) -> LocalIdentityProvider {
    LocalIdentityProvider::new(auth, None, loopback(), clock(), None)
}

fn from(peer: &str, headers: &[(&str, &str)]) -> AuthRequest {
    let request = AuthRequest::default().with_source_ip(peer.parse().unwrap());
    headers
        .iter()
        .fold(request, |r, (k, v)| r.with_header(k, v))
}

async fn resolve(provider: &LocalIdentityProvider, request: &AuthRequest) -> Principal {
    provider.resolve(request).await.unwrap()
}

fn bearer(token: &str) -> AuthRequest {
    AuthRequest::default().with_header("Authorization", &format!("Bearer {token}"))
}

#[test]
fn principal_name() {
    let mut principal = Principal::new("sub", [Role::Viewer]);
    assert_eq!(principal.name(), "sub");
    principal.display_name = Some(String::new());
    assert_eq!(principal.name(), "sub");
    principal.display_name = Some("Name".to_owned());
    assert_eq!(principal.name(), "Name");
    principal.claims = claims(json!({"email": "someone@example.org"}));
    let shown = format!("{principal:?}");
    assert!(
        shown.contains("email") && !shown.contains("someone@"),
        "{shown}"
    );
}

#[tokio::test]
async fn headers_name_the_principal() {
    let provider = provider(header_config());
    let alice = [("x-uterm-principal", "alice")];
    let principal = resolve(&provider, &from("127.0.0.1", &alice)).await;
    assert_eq!(
        (principal.subject_id.as_str(), names(&principal.roles)),
        ("alice", vec!["viewer"])
    );
    assert!(principal.scopes.is_empty() && principal.tenant_id.is_none());
    for role in ["viewer", "operator", "admin"] {
        let headers = [("X-Uterm-Principal", "u"), ("X-Uterm-Role", role)];
        assert_eq!(
            names(&resolve(&provider, &from("::1", &headers)).await.roles),
            [role]
        );
    }
    let cookie = from("127.0.0.1", &[]).with_cookie("uterm_principal", " cookie_user ");
    assert_eq!(resolve(&provider, &cookie).await.subject_id, "cookie_user");
    assert_eq!(
        resolve(&provider, &from("127.0.0.1", &[])).await,
        anonymous()
    );
}

/// The name that a page left in its cookie.
#[tokio::test]
async fn a_cookie_names_the_principal_whatever_the_name() {
    let provider = provider(header_config());
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/serverlogins_golden.json"
    );
    let golden = loads(&std::fs::read_to_string(path).unwrap()).unwrap();
    let rows = golden["principal_cookie"].as_array().unwrap();
    assert_eq!(rows.len(), 19);
    for row in rows {
        let mut headers = HeaderMap::new();
        let cookie = format!("uterm_principal={}", row["set"].as_str().unwrap());
        headers.insert("cookie", cookie.parse().unwrap());
        let request = AuthRequest::from_headers(&headers, Some("127.0.0.1".parse().unwrap()));
        let principal = resolve(&provider, &request).await;
        assert_eq!(principal.subject_id, row["read"], "{row}");
    }
}

#[tokio::test]
async fn header_tenants() {
    let provider = provider(header_config());
    let with = |tenant| {
        from(
            "127.0.0.1",
            &[("x-uterm-principal", "alice"), ("x-uterm-tenant", tenant)],
        )
    };
    let principal = resolve(&provider, &with("acme")).await;
    assert_eq!(principal.tenant_id.as_deref(), Some("acme"));
    assert_eq!(resolve(&provider, &with("bad tenant!")).await, anonymous());
    assert_eq!(resolve(&provider, &with("  ")).await.tenant_id, None);
}

/// The proxy names a user and leaves out the role; the browser adds a cookie.
#[tokio::test]
async fn a_cookie_does_not_add_to_the_headers() {
    let provider = provider(header_config());
    let request = from("127.0.0.1", &[("x-uterm-principal", "mallory")])
        .with_cookie("uterm_role", "admin")
        .with_cookie("uterm_tenant", "acme");
    let principal = resolve(&provider, &request).await;
    assert_eq!(
        (names(&principal.roles), principal.tenant_id),
        (vec!["viewer"], None)
    );
}

#[tokio::test]
async fn a_repeated_identity_header_is_nobody() {
    let provider = provider(header_config());
    let headers = [
        ("x-uterm-principal", "alice"),
        ("x-uterm-role", "admin"),
        ("x-uterm-role", "viewer"),
    ];
    assert_eq!(
        resolve(&provider, &from("127.0.0.1", &headers)).await,
        anonymous()
    );
}

#[tokio::test]
async fn only_trusted_peers_may_name_somebody() {
    let headers = [("x-uterm-principal", "alice"), ("x-uterm-role", "admin")];
    let unknown_peer = headers
        .iter()
        .fold(AuthRequest::default(), |r, (k, v)| r.with_header(k, v));
    let (audit, events) = recorder();
    let mut auth = header_config();
    auth.trusted_proxy_ips = vec![
        "10.0.0.5".to_owned(),
        "::ffff:10.0.0.6".to_owned(),
        "x".to_owned(),
    ];
    let listed = LocalIdentityProvider::new(auth, None, loopback(), clock(), Some(audit));
    for peer in ["10.0.0.5", "::ffff:10.0.0.5", "10.0.0.6"] {
        assert_eq!(
            resolve(&listed, &from(peer, &headers)).await.subject_id,
            "alice",
            "{peer}"
        );
    }
    assert!(events.lock().unwrap().is_empty());
    // Loopback is no exception once there is a list.
    for peer in ["10.0.0.7", "127.0.0.1", "::a00:5"] {
        assert_eq!(
            resolve(&listed, &from(peer, &headers)).await,
            anonymous(),
            "{peer}"
        );
    }
    assert_eq!(resolve(&listed, &unknown_peer).await, anonymous());
    let events = std::mem::take(&mut *events.lock().unwrap());
    assert_eq!((events.len(), events[0].action), (4, "auth.failure"));
    assert_eq!(
        Value::Object(events[0].detail.clone()),
        json!({"method": "header", "reason": "untrusted_source", "source_ip": "10.0.0.7"})
    );

    let unlisted = provider(header_config());
    assert_eq!(
        resolve(&unlisted, &from("::ffff:127.0.0.1", &headers))
            .await
            .subject_id,
        "alice"
    );
    assert_eq!(
        resolve(&unlisted, &from("192.0.2.1", &headers)).await,
        anonymous()
    );
    assert_eq!(resolve(&unlisted, &unknown_peer).await, anonymous());
}

#[tokio::test]
async fn an_unknown_mode_is_an_error() {
    let auth = AuthConfig {
        mode: " None ".to_owned(),
        ..AuthConfig::default()
    };
    let error = provider(auth)
        .resolve(&AuthRequest::default())
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "unknown auth mode: 'none'");
}

/// Whatever the mode is called, only `jwt` believes a token. In the modes for
/// keys its bearer is nobody; in one that does not exist there is no answer.
#[tokio::test]
async fn any_other_mode_takes_api_keys_only() {
    let keys = Arc::new(ApiKeyStore::new(clock()));
    let (key, _) = keys
        .create_for_tenant("acme", "ci", scopes(&["viewer"]), None)
        .unwrap();
    for mode in ["", " ", "api_key", "webhook", "unheard-of", "jwt_"] {
        let auth = AuthConfig {
            mode: mode.to_owned(),
            api_keys_enabled: true,
            ..jwt_config()
        };
        let provider =
            LocalIdentityProvider::new(auth, Some(keys.clone()), loopback(), clock(), None);
        for request in [AuthRequest::default(), bearer(&token(json!({})))] {
            let caller = provider.resolve(&request).await.ok();
            let known = ["api_key", "webhook"].contains(&mode);
            assert_eq!(caller, known.then(anonymous), "{mode:?}");
        }
        let request = AuthRequest::default().with_header("X-API-Key", key.expose());
        let caller = resolve(&provider, &request).await;
        assert!(caller.subject_id.starts_with("apikey:"), "{mode:?}");
    }
}

#[tokio::test]
async fn a_blank_key_checks_nothing() {
    for blank in [&" ".repeat(40), " "] {
        let mut auth = jwt_config();
        auth.jwt_public_key_pem = Some(Secret::from(blank));
        let forged = super::sign_hs256(&claims(json!({"roles": "admin"})), blank);
        let read = provider(auth).principal_from_jwt(&forged).await;
        assert_eq!(read.unwrap_err(), JwtError::NoKey, "{}", blank.len());
    }
}

#[tokio::test]
async fn jwt_sources_in_order() {
    let mut auth = jwt_config();
    auth.token_cookie = "uterm_token".to_owned();
    let (audit, events) = recorder();
    let provider = LocalIdentityProvider::new(auth, None, loopback(), clock(), Some(audit));
    let named = |name: &str| token(json!({"sub": name}));
    let mut request = AuthRequest::default();
    assert_eq!(resolve(&provider, &request).await, anonymous());
    assert!(events.lock().unwrap().is_empty());
    request = request.with_cookie("uterm_token", &named("token-cookie"));
    assert_eq!(
        resolve(&provider, &request).await.subject_id,
        "token-cookie"
    );
    request = request.with_cookie("CF_Authorization", &named("cf-cookie"));
    assert_eq!(resolve(&provider, &request).await.subject_id, "cf-cookie");
    request = request.with_header("Cf-Access-Jwt-Assertion", &named("cf-header"));
    assert_eq!(resolve(&provider, &request).await.subject_id, "cf-header");
    request = request.with_header("Authorization", &format!("Bearer {}", named("bearer")));
    assert_eq!(resolve(&provider, &request).await.subject_id, "bearer");

    // The plain-text header Cloudflare adds proves nothing.
    let email = "cf-access-authenticated-user-email";
    let request = AuthRequest::default().with_header(email, "admin@example.org");
    assert_eq!(resolve(&provider, &request).await, anonymous());
    // A refused token is not tried again as something else.
    let request = bearer("x.y.z").with_cookie("uterm_token", &named("cookie"));
    assert_eq!(resolve(&provider, &request).await, anonymous());
    let events = events.lock().unwrap();
    let actions: Vec<_> = events
        .iter()
        .map(|e| (e.action, e.principal.as_deref()))
        .collect();
    assert_eq!(
        actions[3..],
        [("auth.success", Some("bearer")), ("auth.failure", None)]
    );
}

#[tokio::test]
async fn roles_and_scopes_from_claims() {
    let provider = provider(jwt_config());
    let roles = |roles: Value| names(&provider.roles_from_claims(&claims(json!({"roles": roles}))));
    assert_eq!(
        roles(json!("operator, ADMIN\tviewer")),
        ["viewer", "operator", "admin"]
    );
    assert_eq!(roles(json!(["Operator ", 1, null])), ["operator"]);
    for nothing in [
        json!([]),
        json!(["root"]),
        json!(""),
        json!({"admin": 1}),
        json!(7),
        json!(null),
    ] {
        assert_eq!(roles(nothing), ["viewer"]);
    }
    assert_eq!(
        provider.scopes_from_claims(&claims(json!({}))),
        BTreeSet::new()
    );
    let name = AuthConfig::default().jwt_scopes_claim;
    let scoped = |value: Value| provider.scopes_from_claims(&claims(json!({name.clone(): value})));
    assert_eq!(
        scoped(json!(" b  a ")),
        BTreeSet::from(["a".to_owned(), "b".to_owned()])
    );
    assert_eq!(
        scoped(json!(["a", " ", 5])),
        BTreeSet::from(["a".to_owned(), "5".to_owned()])
    );
    assert!(scoped(json!({"a": 1})).is_empty());
}

#[test]
fn the_default_role_is_filtered_too() {
    let role = |default: Option<&str>, claim: Value| {
        let mut auth = jwt_config();
        auth.jwt_default_role = default.map(str::to_owned);
        names(&provider(auth).roles_from_claims(&claims(json!({"roles": claim}))))
    };
    assert_eq!(role(Some(" Operator "), json!(null)), ["operator"]);
    assert_eq!(role(Some("operator"), json!(["root"])), ["operator"]);
    assert_eq!(role(Some("operator"), json!(["admin"])), ["admin"]);
    assert_eq!(role(Some("superuser"), json!(null)), ["viewer"]);
    assert_eq!(role(None, json!(null)), ["viewer"]);
}

#[tokio::test]
async fn jwt_claims_make_the_principal() {
    let provider = provider(jwt_config());
    let read = |changes: Value| {
        let token = token(changes);
        let provider = &provider;
        async move { provider.principal_from_jwt(&token).await }
    };
    let principal = read(json!({"tenant_id": " acme ", "roles": ["admin"]}))
        .await
        .unwrap();
    assert_eq!(principal.tenant_id.as_deref(), Some("acme"));
    assert_eq!(principal.claims["iss"], json!("provide-uterm"));
    assert_eq!(
        read(json!({"tenant_id": "  "})).await.unwrap().tenant_id,
        None
    );
    let error = |message| Err(JwtError::Claim(message));
    assert_eq!(
        read(json!({"tenant_id": "-x"})).await,
        error("invalid tenant_id claim")
    );
    assert_eq!(
        read(json!({"sub": "  "})).await,
        error("sub claim is required")
    );
    assert_eq!(read(json!({"sub": 5})).await, Err(JwtError::InvalidSubject));
    assert_eq!(read(json!({"jti": 5})).await, Err(JwtError::InvalidJti));
    assert_eq!(
        read(json!({"iss": "other"})).await,
        Err(JwtError::InvalidIssuer("Invalid issuer"))
    );
    assert_eq!(
        read(json!({"exp": NOW_S - 3600})).await,
        Err(JwtError::Expired)
    );
    // One issued in the future would be immune to every revocation cutoff.
    assert_eq!(
        read(json!({"iat": NOW_S + 3600})).await,
        Err(JwtError::Immature("iat"))
    );
    assert!(read(json!({"iat": NOW_S + 10})).await.is_ok());
}

#[tokio::test]
async fn an_admin_can_be_confined_to_a_session() {
    let provider = provider(jwt_config());
    let mut session = session_named("s1");
    session.visibility = crate::serverconfig::Visibility::Private;
    for (claim, scope) in [
        (json!({"admin_session_scope": " s1 "}), Some("s1")),
        (json!({}), None),
        (json!({"admin_session_scope": "7"}), Some("7")),
    ] {
        let mut changes = claim;
        changes["roles"] = json!("admin");
        let token = token(changes);
        let principal = provider.principal_from_jwt(&token).await.unwrap();
        assert_eq!(principal.admin_session_scope.as_deref(), scope);
        assert_eq!(
            LocalAuthorizationProvider.is_admin(&principal).await,
            scope.is_none()
        );
        let reads = LocalAuthorizationProvider
            .can_read_session(&principal, &session)
            .await;
        assert_eq!(reads, scope != Some("7"));
    }
}

fn scopes(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn key_provider(store: &Arc<ApiKeyStore>, enabled: bool) -> LocalIdentityProvider {
    let auth = AuthConfig {
        api_keys_enabled: enabled,
        ..jwt_config()
    };
    LocalIdentityProvider::new(auth, Some(store.clone()), loopback(), clock(), None)
}

fn with_key(key: &str) -> AuthRequest {
    AuthRequest::default().with_header("X-API-Key", key)
}

#[tokio::test]
async fn an_api_key_has_the_highest_role_it_names() {
    let store = Arc::new(ApiKeyStore::new(clock()));
    let provider = key_provider(&store, true);
    let cases: [(&[&str], &str); 6] = [
        (&["viewer"], "viewer"),
        (&["operator", "viewer"], "operator"),
        (&["admin", "operator"], "admin"),
        (&[], ""),
        (&["administrator"], ""),
        (&["Admin"], ""),
    ];
    for (named, role) in cases {
        let (raw, key) = store
            .create_for_tenant("acme", "ci", scopes(named), None)
            .unwrap();
        let principal = resolve(&provider, &with_key(raw.expose())).await;
        if role.is_empty() {
            assert_eq!(principal, anonymous(), "{named:?}");
            continue;
        }
        assert_eq!(principal.subject_id, format!("apikey:{}", key.key_id));
        assert_eq!(
            (names(&principal.roles), principal.scopes),
            (vec![role], scopes(&["*"]))
        );
        assert_eq!(principal.tenant_id.as_deref(), Some("acme"));
        assert_eq!(principal.claims["key_name"], json!("ci"));
    }
}

#[tokio::test]
async fn an_api_key_comes_first_and_falls_through() {
    let store = Arc::new(ApiKeyStore::new(clock()));
    let (raw, _) = store
        .create_for_tenant("acme", "ci", scopes(&["operator"]), None)
        .unwrap();
    let both = bearer(&token(json!({}))).with_header("x-api-key", raw.expose());
    let subject = |principal: Principal| principal.subject_id;
    let enabled = key_provider(&store, true);
    assert!(subject(resolve(&enabled, &both).await).starts_with("apikey:"));
    assert_eq!(
        subject(resolve(&key_provider(&store, false), &both).await),
        "user-1"
    );
    let wrong = bearer(&token(json!({}))).with_header("x-api-key", "nope");
    assert_eq!(subject(resolve(&enabled, &wrong).await), "user-1");
    // A key without a tenant authenticates nobody.
    let (flat, _) = store.create("flat", scopes(&["admin"]), None).unwrap();
    assert_eq!(
        resolve(&enabled, &with_key(flat.expose())).await,
        anonymous()
    );
    let auth = AuthConfig {
        api_keys_enabled: true,
        ..jwt_config()
    };
    let storeless = LocalIdentityProvider::new(auth, None, loopback(), clock(), None);
    assert_eq!(
        resolve(&storeless, &with_key(raw.expose())).await,
        anonymous()
    );
}

#[test]
fn api_key_store() {
    let clock = clock();
    let store = ApiKeyStore::new(shared(&clock));
    let (raw, key) = store.create("ci", scopes(&["viewer"]), Some(60)).unwrap();
    assert_eq!((raw.expose().len(), key.key_id.len()), (43, 16));
    assert_eq!(
        (key.created_at, key.expires_at, key.last_used_at),
        (NOW, Some(NOW + 60.0), None)
    );
    assert_eq!(
        store.validate(raw.expose()).unwrap().last_used_at,
        Some(NOW)
    );
    assert_eq!(store.validate("other"), None);
    clock.set_wall(NOW + 60.0);
    assert!(store.validate(raw.expose()).is_some());
    clock.set_wall(NOW + 61.0);
    assert_eq!(store.validate(raw.expose()), None);

    let (forever, _) = store.create("forever", scopes(&[]), Some(0)).unwrap();
    clock.set_wall(NOW + 1e9);
    assert!(store.validate(forever.expose()).is_some());

    let (raw, mine) = store
        .create_for_tenant(" acme ", "mine", scopes(&[]), None)
        .unwrap();
    assert_eq!(mine.tenant_id, "acme");
    assert_eq!(store.tenant_of(&mine.key_id).as_deref(), Some("acme"));
    assert_eq!(store.find(&mine.key_id).as_ref(), Some(&mine));
    assert_eq!(store.tenant_of("missing"), None);
    assert_eq!(store.find("missing"), None);
    for bad in ["", " ", "-acme", "a b"] {
        let error = store
            .create_for_tenant(bad, "x", scopes(&[]), None)
            .unwrap_err();
        assert_eq!(error.to_string(), INVALID_TENANT_MESSAGE);
        assert!(!store.revoke_for_tenant(&mine.key_id, bad));
        assert!(
            !store.revoke_for_tenant(&key.key_id, bad),
            "a flat key by {bad:?}"
        );
        assert_eq!(store.list_keys_for_tenant(bad).len(), 0);
    }
    assert!(!store.revoke_for_tenant(&mine.key_id, "globex"));
    assert_eq!(store.list_keys_for_tenant("acme").len(), 1);
    assert!(store.revoke_for_tenant(&mine.key_id, "acme"));
    // Revocation removes the active listing but retains the ownership record.
    assert_eq!(store.tenant_of(&mine.key_id).as_deref(), Some("acme"));
    assert!(store.find(&mine.key_id).unwrap().revoked);
    assert_eq!(store.list_keys_for_tenant("acme").len(), 0);
    assert_eq!(store.validate(raw.expose()), None);
    assert_eq!(
        (store.revoke(&key.key_id), store.revoke("nope")),
        (true, false)
    );
    assert_eq!(store.list_keys().len(), 3);
    assert!(!format!("{:?}{store:?}", store.list_keys()).contains("digest"));
}

#[test]
fn requests_read_from_http_headers() {
    let mut headers = HeaderMap::new();
    headers.append("Authorization", HeaderValue::from_static("Bearer t"));
    headers.append(
        "cookie",
        HeaderValue::from_static(r#"a=1; b = "x\"\054\\" ;;=;c; a=2"#),
    );
    headers.append("x-name", HeaderValue::from_bytes(b"\xe9t\xe9").unwrap());
    let peer = "::ffff:192.0.2.1".parse().unwrap();
    let request = AuthRequest::from_headers(&headers, Some(peer));
    assert_eq!(extract_bearer_token(&request), Some("t"));
    assert_eq!(
        (request.cookie("a"), request.cookie("b")),
        (Some("2"), Some("x\",\\"))
    );
    assert_eq!((request.cookie(""), request.cookie("d")), (Some("c"), None));
    assert_eq!(request.header("X-Name"), Some("été"));
    assert_eq!(request.source_ip().unwrap().to_string(), "192.0.2.1");
    let shown = format!("{request:?}");
    assert!(
        shown.contains("authorization") && !shown.contains("Bearer"),
        "{shown}"
    );
}

#[test]
fn peer_addresses_are_read_strictly() {
    for (text, read) in [
        (" 10.0.0.1 ", Some("10.0.0.1")),
        ("::ffff:10.0.0.1", Some("10.0.0.1")),
        ("0:0::1", Some("::1")),
        ("010.0.0.1", None),
        ("10.1", None),
        ("10.0.0.0/8", None),
        ("fe80::1%en0", None),
        ("[::1]", None),
        ("localhost", None),
        ("", None),
    ] {
        assert_eq!(
            parse_peer_ip(text),
            read.map(|ip| ip.parse().unwrap()),
            "{text:?}"
        );
    }
}

proptest! {
    #[test]
    fn roles_are_ordered_and_never_invented(named in prop::collection::vec("(?i)[a-z]{1,8}|viewer|operator|admin", 0..5)) {
        let roles = filter_known_roles(&named);
        prop_assert!(!roles.is_empty());
        for role in &roles {
            let stated = named.iter().any(|n| n.to_lowercase() == role.as_str());
            prop_assert!(stated || (*role == Role::Viewer && roles.len() == 1));
        }
        prop_assert!(Role::Viewer < Role::Operator && Role::Operator < Role::Admin);
    }

    /// Whatever the claims, the principal has no role, scope or capability
    /// the token does not state.
    #[test]
    fn a_token_grants_only_what_it_states(
        roles in crate::pycompat::strategies::json(),
        scope in crate::pycompat::strategies::json(),
        confined in crate::pycompat::strategies::json(),
    ) {
        let scopes_claim = AuthConfig::default().jwt_scopes_claim;
        let token = token(json!({
            "roles": roles, scopes_claim: scope, "admin_session_scope": confined,
        }));
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let read = runtime.block_on(provider(jwt_config()).principal_from_jwt(&token));
        let Ok(principal) = read else { return Ok(()) };
        let stated = roles.to_string().to_lowercase();
        for role in &principal.roles {
            prop_assert!(*role == Role::Viewer || stated.contains(role.as_str()));
        }
        let admin = runtime.block_on(LocalAuthorizationProvider.is_admin(&principal));
        prop_assert!(!admin || confined.is_null());
    }

    #[test]
    fn cookies_never_panic(header in "[ -~]{0,64}") {
        let mut headers = HeaderMap::new();
        headers.insert("cookie", HeaderValue::from_str(&header).unwrap());
        let _ = AuthRequest::from_headers(&headers, None);
    }
}

/// The hub reads the roles by their names, and knows nobody's scopes or links.
#[test]
fn the_hub_is_told_who_somebody_is() {
    let mut ada = Principal::new("ada", [Role::Operator, Role::Admin]);
    ada.tenant_id = Some("acme".to_owned());
    ada.claims = Map::from_iter([("team".to_owned(), "ops".into())]);
    let told = crate::hub::Principal::from(&ada);
    let want = crate::hub::Principal {
        subject_id: "ada".to_owned(),
        tenant_id: Some("acme".to_owned()),
        roles: ["admin", "operator"].map(str::to_owned).into(),
        claims: ada.claims,
    };
    assert_eq!(told, want);
}

/// Section `sign_ins` of the corpus `withdrawn`: how long a sign-in is good.
#[tokio::test]
async fn a_sign_in_ends_when_its_token_does() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/withdrawn_golden.json"
    );
    let corpus = std::fs::read_to_string(path).unwrap();
    let corpus: Value = serde_json::from_str(&corpus).unwrap();
    let rows = corpus["sign_ins"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    for row in rows {
        let auth = AuthConfig {
            clock_skew_seconds: row["clock_skew_seconds"].as_i64().unwrap(),
            ..jwt_config()
        };
        let token = token(json!({"exp": row["exp"]}));
        let read = provider(auth).principal_from_jwt(&token).await;
        let until = read.unwrap().signed_in_until.unwrap();
        // Anything as far off as 2^53 is never.
        let until = (until < 9_007_199_254_740_992.0).then_some(until);
        assert_eq!(until, row["good_until"].as_f64(), "{row}");
    }
}
