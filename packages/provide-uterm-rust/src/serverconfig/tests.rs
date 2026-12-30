// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use proptest::prelude::*;
use serde_json::{json, Value};

use super::load::deep_merge;
use super::*;
use crate::hub::{ManualClock, TokenBucket, MIN_RATE_PER_SEC};

fn load(text: &str) -> Result<UtermServerConfig, ConfigError> {
    config_from_toml(text, &LoadOptions::default())
}

fn table(value: &Value) -> Table {
    ConfigValue::from(value).as_table().unwrap().clone()
}

/// The first refusal, path included.
fn refusal(text: &str) -> String {
    load(text).unwrap_err().to_string()
}

fn session(value: &Value) -> Result<SessionDefinition, ConfigError> {
    SessionDefinition::from_value(&value.into(), &ConnectorTypes::default())
}

#[test]
fn sessions_and_paths() {
    let config = load(
        r#"
        ui = { app_path = "ops", assets_path = "assets" }
        recording = { enabled_by_default = true, directory = "logs" }
        [server]
        host = "0.0.0.0"
        port = 9001
        public_base_url = "http://127.0.0.1:9001"
        [[sessions]]
        session_id = "bbs"
        connector_type = "telnet"
        input_mode = "hijack"
        ephemeral = true
        host = "bbs.example.com"
        port = 23
        tags = ["public", "bbs"]
        connector_config = { host = "overridden", extra = "kept" }
        "#,
    )
    .unwrap();
    assert_eq!(
        (config.server.host.as_str(), config.server.port),
        ("0.0.0.0", 9001)
    );
    assert_eq!(
        (config.ui.app_path.as_str(), config.ui.assets_path.as_str()),
        ("/ops", "/assets")
    );
    assert!(config.recording.enabled_by_default);
    assert_eq!(config.recording.directory, PathBuf::from("logs"));
    let [session] = config.sessions.as_slice() else {
        panic!("{:?}", config.sessions);
    };
    assert_eq!(session.display_name, "bbs");
    assert_eq!(session.input_mode, SessionInputMode::Hijack);
    assert!(session.ephemeral);
    let connector = json!({"host": "bbs.example.com", "extra": "kept", "port": 23});
    assert_eq!(Value::Object(session.connector_config.0.clone()), connector);
}

#[test]
fn partial_sections_keep_the_defaults() {
    let config = load(
        "fanout_allow_unknown_members = true\n[auth]\nprincipal_header = \"x-user\"\n\
         [control_plane]\ndatabase_url = \"sqlite:///tmp/cp.db\"\n[server]\nport = 9999\n",
    )
    .unwrap();
    assert_eq!(config.auth.mode, "dev_token");
    assert_eq!(config.auth.principal_header, "x-user");
    assert!(config.fanout_allow_unknown_members);
    assert_eq!(config.control_plane.backend, ControlPlaneBackend::Memory);
    assert_eq!(config.server.port, 9999);
    // Already derived in the defaults the document is merged over.
    assert_eq!(config.server.public_base_url, "http://127.0.0.1:8780");
}

#[test]
fn an_empty_public_url_is_derived() {
    let config = load("[server]\nhost = \"10.0.0.1\"\nport = 9090\npublic_base_url = \"\"\n");
    assert_eq!(
        config.unwrap().server.public_base_url,
        "http://10.0.0.1:9090"
    );
}

#[test]
fn refusals_name_the_setting() {
    for (text, want) in [
        (
            "[server]\nport = 70000",
            "server.port: Input should be less than or equal to 65535",
        ),
        (
            "[server]\nport = -1",
            "server.port: Input should be greater than or equal to 0",
        ),
        (
            "[auth]\nclock_skew_seconds = -1",
            "auth.clock_skew_seconds: Value error, auth.clock_skew_seconds must be >= 0, got: -1",
        ),
        (
            "[auth]\nwebhook_idp_timeout_s = nan",
            "auth.webhook_idp_timeout_s: Value error, auth.webhook_idp_timeout_s must be a \
             finite number >= 0, got: nan",
        ),
        (
            "[governance]\nbehavioral_max_cps = inf",
            "governance.behavioral_max_cps: Value error, governance.behavioral_max_cps must be \
             a finite number >= 0, got: inf",
        ),
        (
            "[recording]\ndirectory = \"a\\u0000b\"",
            "recording.directory: Value error, a path must not contain a NUL",
        ),
        (
            "[pam]\nrequire_peer_uids = [0, \"x\"]",
            "pam.require_peer_uids[1]: ",
        ),
        (
            "[[sessions]]\nsession_id = \"s\"\nweight = nan",
            "sessions[0].connector_config: ",
        ),
        (
            "[[graphical_targets]]\nbogus = 1",
            "graphical_targets[0].bogus: Extra inputs",
        ),
        (
            "graphical_targets = [1]",
            "graphical_targets[0]: Input should be a valid dictionary",
        ),
        (
            "sessions = \"nope\"",
            "sessions: Input should be a valid list",
        ),
        ("server = []", "[server] must be a table (got list)"),
        (
            "governance = 1",
            "governance: Input should be a valid dictionary or instance of ",
        ),
    ] {
        let got = refusal(text);
        assert!(got.starts_with(want), "{text}: {got}");
    }
}

#[test]
fn screen_interval() {
    for (literal, got) in [
        ("nan", "nan"),
        ("inf", "inf"),
        ("-inf", "-inf"),
        ("-1", "-1.0"),
        ("0.125", "0.125"),
        ("-1234567", "-1234567.0"),
        ("1e-5", "1e-05"),
        ("-1e20", "-1e+20"),
    ] {
        let error = load(&format!("[recording]\nscreen_interval_s = {literal}")).unwrap_err();
        assert_eq!(
            error.message(),
            format!(
                "Value error, recording.screen_interval_s must be 0 (only screens sent to a \
                 viewer) or a finite number of seconds >= 0.25, got: {got}"
            )
        );
    }
    for good in ["0", "0.0", "-0.0", "0.25", "1e300"] {
        load(&format!("[recording]\nscreen_interval_s = {good}")).unwrap();
    }
}

/// A rate that a bucket could not honour is refused: 0 and infinity would
/// disable the limit or everything, and below 1 no call is ever let through.
#[test]
fn rates() {
    for key in [
        "rest_acquire_rate_limit_per_sec",
        "rest_send_rate_limit_per_sec",
        "browser_rate_limit_per_sec",
    ] {
        for (literal, got) in [
            ("0", "0.0"),
            ("-1", "-1.0"),
            ("0.05", "0.05"),
            ("0.99", "0.99"),
            ("nan", "nan"),
            ("inf", "inf"),
            ("-inf", "-inf"),
        ] {
            let rule = if literal.contains('n') {
                "a finite number "
            } else {
                ""
            };
            let error = load(&format!("{key} = {literal}")).unwrap_err();
            let want = format!("Value error, {key} must be {rule}>= 1.0, got: {got}");
            assert_eq!(error.message(), want);
        }
        for good in ["1", "1.5", "1000"] {
            load(&format!("{key} = {good}")).unwrap();
        }
    }
    let config = UtermServerConfig::default();
    assert!(config.browser_rate_limit_per_sec >= MIN_RATE_PER_SEC);
    let clock = Arc::new(ManualClock::new(0.0));
    let bucket = TokenBucket::new(config.browser_rate_limit_per_sec, None, clock);
    assert!(bucket.unwrap().allow());
}

#[test]
fn cloudflare_access_fills_what_is_empty() {
    let filled = |text: &str| {
        let auth = load(&format!("[auth]\n{text}")).unwrap().auth;
        (auth.jwt_jwks_url, auth.jwt_issuer)
    };
    let issuer = "https://myteam.cloudflareaccess.com".to_owned();
    let keys = Some(format!("{issuer}/cdn-cgi/access/certs"));
    for team in [
        "myteam",
        " https://myteam.cloudflareaccess.com/x ",
        "http://myteam",
    ] {
        let text = format!("cf_access_team_domain = \"{team}\"\njwt_issuer = \"\"");
        assert_eq!(filled(&text), (keys.clone(), issuer.clone()));
    }
    let text = "cf_access_team_domain = \"myteam\"\njwt_jwks_url = \"https://k.example/jwks\"";
    let own = (
        Some("https://k.example/jwks".to_owned()),
        "provide-uterm".to_owned(),
    );
    assert_eq!(filled(text), own);
    let nothing = filled("cf_access_team_domain = \"https:///cdn-cgi\"\njwt_issuer = \"\"");
    assert_eq!(nothing, (None, String::new()));
}

/// Recorded from `_require_secure_url`, except that it accepts the last two,
/// which no client can call.
#[test]
fn secure_urls() {
    for good in [
        "",
        "HTTP://localhost",
        "http://user@localhost/",
        "httpS://x",
        " https://x",
        "http://api.localhost/cb",
        "http://[::1]:8080/",
    ] {
        require_secure_url(Some(good), "f").unwrap();
    }
    for bad in [
        "http://[::1",
        "http:///x",
        "http://127.1/",
        "http://2130706433/",
        "//x",
        " ",
        "ftp://files.example.com",
        "http://evil#@localhost",
        "http://localhost@evil",
        "http://localhost\\@evil",
        "http://ev\til",
        "http://[::1%25x]/",
        "http://[fe80::1]/",
        "http://loc\u{2100}alhost",
        "http://LOCALHOST.",
        "http://localhost.evil.example",
        "http://a b c",
        "http://localhost:abc/",
        "https:",
    ] {
        assert!(require_secure_url(Some(bad), "f").is_err(), "{bad}");
    }
}

#[test]
fn mount_paths() {
    for (value, want) in [
        ("", "/fallback"),
        ("///", "/"),
        ("//evil.example", "/evil.example"),
        ("\\\\evil.example", "/evil.example"),
        ("/\t/evil.example", "/evil.example"),
        ("/a//b", "/a//b"),
        ("/app /", "/app"),
        ("/ //", "/"),
        ("/a b/c/\t /\u{85}/", "/a b/c"),
        ("/admin/", "/admin"),
    ] {
        assert_eq!(url::clean_path(value, "/fallback"), want, "{value}");
    }
    assert_eq!((mount_prefix("/"), mount_prefix("/app")), ("", "/app"));
    for (host, loopback) in [
        (" Localhost ", true),
        ("::1", true),
        ("127.0.0.2", false),
        ("0:0:0:0:0:0:0:1", false),
        ("localhost.example", false),
        ("", false),
    ] {
        assert_eq!(is_loopback_host(host), loopback, "{host}");
    }
}

/// Pydantic's reading of loose spellings, recorded from
/// `AuthConfig(clock_skew_seconds=…)`, `AuthConfig(webhook_idp_timeout_s=…)`
/// and `SecurityConfig(block_private_connector_targets=…)`.
#[test]
fn loose_spellings() {
    let kind = |result: Result<String, ConfigError>| match result {
        Ok(value) => value,
        Err(error) => error.details()[0].kind.as_str().to_owned(),
    };
    let skew = |value: Value| {
        let auth = AuthConfig::from_value(&(&json!({"clock_skew_seconds": value})).into());
        kind(auth.map(|a| a.clock_skew_seconds.to_string()))
    };
    for (text, want) in [
        ("0x10", "int_parsing"),
        ("1_000", "1000"),
        ("+5", "5"),
        (" 7\n", "7"),
        ("30.00", "30"),
        ("3e1", "int_parsing"),
        ("1__0", "int_parsing"),
        ("_1", "int_parsing"),
        ("", "int_parsing"),
        (".0", "int_parsing"),
        ("5.", "int_parsing"),
        ("007", "7"),
        ("\u{663}", "int_parsing"),
        ("+ 5", "int_parsing"),
        ("1_0.0", "10"),
        ("-0", "0"),
        ("99999999999999999999", "int_parsing_size"),
    ] {
        assert_eq!(skew(json!(text)), want, "{text}");
    }
    assert_eq!(skew(json!(1e30)), "int_parsing_size");
    assert_eq!(skew(json!([])), "int_type");
    let timeout = |value: Value| {
        let auth = AuthConfig::from_value(&(&json!({"webhook_idp_timeout_s": value})).into());
        kind(auth.map(|a| a.webhook_idp_timeout_s.to_string()))
    };
    for (text, want) in [
        ("1_0.5", "10.5"),
        ("_1.5", "float_parsing"),
        (" 2.5 ", "2.5"),
        ("", "float_parsing"),
        ("1e3", "1000"),
        ("0x1p3", "float_parsing"),
        (".5", "0.5"),
        ("1_.5", "1.5"),
        // Read as a number, then refused as a timeout.
        ("nan", "value_error"),
        ("-Infinity", "value_error"),
    ] {
        assert_eq!(timeout(json!(text)), want, "{text}");
    }
    let flag = |value: Value| {
        let value = json!({"block_private_connector_targets": value});
        kind(
            SecurityConfig::from_value(&(&value).into())
                .map(|s| s.block_private_connector_targets.to_string()),
        )
    };
    for (value, want) in [
        (json!(1.0), "true"),
        (json!(0), "false"),
        (json!(2.0), "bool_parsing"),
        (json!(-1), "bool_parsing"),
        (json!(0.5), "bool_type"),
        (json!("Yes"), "true"),
        (json!("N"), "false"),
        (json!(" true"), "bool_parsing"),
        (json!(null), "bool_type"),
    ] {
        assert_eq!(flag(value.clone()), want, "{value}");
    }
}

/// Recorded from `SessionDefinition(created_at=…)`; a time without an offset
/// is UTC here.
#[test]
fn creation_times() {
    let created = |value: Value| {
        let session = session(&json!({"session_id": "s", "created_at": value}));
        session.map(|s| s.created_at.to_string()).ok()
    };
    for (value, want) in [
        (json!("2020-01-02"), "2020-01-02T00:00:00Z"),
        (json!("2020-01-02T03:04:05"), "2020-01-02T03:04:05Z"),
        (json!("2020-01-02 03:04"), "2020-01-02T03:04:00Z"),
        (json!("2020-01-02T03:04:05+02:00"), "2020-01-02T01:04:05Z"),
        (json!("2020-01-02T03:04:05-0530"), "2020-01-02T08:34:05Z"),
        (json!(0), "1970-01-01T00:00:00Z"),
        (json!(1e12), "2001-09-09T01:46:40Z"),
        (json!("1700000000"), "2023-11-14T22:13:20Z"),
        (json!(1.5), "1970-01-01T00:00:01.5Z"),
        (json!("-5"), "1969-12-31T23:59:55Z"),
    ] {
        assert_eq!(created(value.clone()).as_deref(), Some(want), "{value}");
    }
    for bad in [
        json!("junk"),
        json!(""),
        json!("nan"),
        json!("inf"),
        json!(1e20),
        json!("2020-02-30T00:00:00Z"),
        json!(true),
        json!(null),
        json!([]),
    ] {
        assert_eq!(created(bad.clone()), None, "{bad}");
    }
    let toml = "[[sessions]]\nsession_id = \"s\"\ncreated_at = 1979-05-27T07:32:00Z";
    let got = load(toml).unwrap().sessions[0].created_at;
    assert_eq!(got, "1979-05-27T07:32:00Z".parse::<Timestamp>().unwrap());
    assert!(load("[[sessions]]\nsession_id = \"s\"\ncreated_at = 07:32:00").is_err());
}

/// Numerals count; marks and numbers that are no digits do not.
#[test]
fn session_ids() {
    for good in ["\u{663}", "\u{2177}", "\u{1c}s", "s\n", "_-"] {
        session(&json!({"session_id": good})).unwrap();
    }
    for bad in ["\u{b2}", "a\u{301}", "a\u{200b}", "a.b", "../x", "a b"] {
        assert!(session(&json!({"session_id": bad})).is_err(), "{bad}");
    }
}

#[test]
fn merging() {
    let base = table(&json!({"a": {"x": 1, "y": 2}, "b": 3, "l": [1, 2]}));
    let over = table(&json!({"a": {"y": 20, "z": 30}, "b": {"x": 1}, "l": [3]}));
    let want = table(&json!({"a": {"x": 1, "y": 20, "z": 30}, "b": {"x": 1}, "l": [3]}));
    assert_eq!(deep_merge(&base, &over), want);
}

/// Neither a secret nor the line it stands on is shown.
#[test]
fn secrets_are_not_shown() {
    let config = load(
        "[auth]\nworker_bearer_token = \"hunter2\"\n[control_plane]\n\
         database_url = \"sqlite:///x?key=hunter2\"\n[[sessions]]\nsession_id = \"s\"\n\
         password = \"hunter2\"\n",
    )
    .unwrap();
    assert!(!format!("{config:?} {:?}", config.to_value()).contains("hunter2"));
    assert_eq!(config.auth.worker_bearer_token.unwrap().expose(), "hunter2");
    let error = load("\n[auth]\nworker_bearer_token = \"hunter2\" x\n").unwrap_err();
    assert!(
        matches!(error, ConfigError::Syntax { line: Some(3), .. }),
        "{error:?}"
    );
    assert!(!format!("{error} {error:?}").contains("hunter2"));
}

#[test]
fn files() {
    let options = LoadOptions::default();
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let docker = load_server_config(Some(&repository.join("docker/server.toml")), &options);
    let docker = docker.unwrap();
    assert_eq!(
        (docker.server.host.as_str(), docker.server.port),
        ("0.0.0.0", 27780)
    );
    assert_eq!(
        (
            docker.auth.mode.as_str(),
            docker.auth.require_jwt_in_production
        ),
        ("jwt", true)
    );
    assert_eq!(docker.auth.jwt_algorithms, ["RS256"]);
    assert_eq!(docker.sessions[0].session_id, "shell-demo");
    assert_eq!(
        docker.recording.directory,
        Path::new("/tmp/uterm-recordings")
    );

    let path = repository.join("scripts/uterm-server.example.toml");
    let example = load_server_config(Some(&path), &options).unwrap();
    assert_eq!(example.auth.mode, "dev_token");
    assert_eq!(example.sessions.len(), 3);
    assert_eq!(example.sessions[2].connector_config["username"], "operator");
    let scripts = path.parent().unwrap().canonicalize().unwrap();
    assert_eq!(
        example.recording.directory,
        scripts.join(".uterm-recordings")
    );

    let default = load_server_config(None, &options).unwrap();
    assert_eq!(default.recording.directory, Path::new(".uterm-recordings"));
}

#[test]
fn files_that_cannot_be_used() {
    let options = LoadOptions::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server.toml");
    let read = || load_server_config(Some(&path), &options);
    assert!(matches!(read(), Err(ConfigError::Read { .. })));
    for (text, relative) in [("rec", "rec"), ("../rec", ""), ("./a/../rec/", "rec")] {
        std::fs::write(&path, format!("[recording]\ndirectory = \"{text}\"")).unwrap();
        let mut want = dir.path().canonicalize().unwrap();
        if relative.is_empty() {
            want.set_file_name("rec");
        } else {
            want.push(relative);
        }
        assert_eq!(read().unwrap().recording.directory, want);
    }
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    assert!(matches!(read(), Err(ConfigError::Read { .. })));
    std::fs::write(&path, "this = = broken").unwrap();
    assert!(matches!(read(), Err(ConfigError::Syntax { .. })));
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_CONFIG_BYTES + 1)
        .unwrap();
    assert!(matches!(read(), Err(ConfigError::TooLarge { .. })));
}

fn profile(id: &str, owner: &str, visibility: ProfileVisibility) -> ConnectionProfile {
    ConnectionProfile {
        profile_id: id.to_owned(),
        owner: owner.to_owned(),
        tenant_id: None,
        name: "P".to_owned(),
        connector_type: ProfileConnector::Ssh,
        host: None,
        port: None,
        username: None,
        tags: Vec::new(),
        input_mode: SessionInputMode::Open,
        recording_enabled: false,
        visibility,
        created_at: 1.0,
        updated_at: 1.0,
    }
}

fn store(dir: &Path) -> FileProfileStore {
    FileProfileStore::new(dir, Arc::new(ManualClock::new(50.0)))
}

#[test]
fn profiles() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a/b");
    let store = store(&nested);
    assert_eq!(store.list_profiles(None).unwrap(), []);
    store
        .create_profile(profile("p1", "alice", ProfileVisibility::Private))
        .unwrap();
    store
        .create_profile(profile("p2", "bob", ProfileVisibility::Shared))
        .unwrap();
    assert_eq!(store.get_profile("p1").unwrap().unwrap().owner, "alice");
    assert_eq!(store.get_profile("nope").unwrap(), None);
    assert_eq!(store.list_profiles(Some("alice")).unwrap().len(), 2);
    assert_eq!(store.list_profiles(Some("bob")).unwrap().len(), 1);

    let updates = table(&json!({
        "name": "Renamed", "connector_type": "telnet", "owner": "mallory", "host": "h",
        "port": 2222, "tags": ["t"], "input_mode": "hijack", "recording_enabled": true,
    }));
    let updated = store.update_profile("p1", &updates).unwrap().unwrap();
    let want = ConnectionProfile {
        name: "Renamed".to_owned(),
        host: Some("h".to_owned()),
        port: Some(2222),
        tags: vec!["t".to_owned()],
        input_mode: SessionInputMode::Hijack,
        recording_enabled: true,
        updated_at: 50.0,
        ..profile("p1", "alice", ProfileVisibility::Private)
    };
    assert_eq!(updated, want);
    assert_eq!(store.get_profile("p1").unwrap(), Some(want.clone()));
    let bad = table(&json!({"visibility": "public"}));
    assert!(matches!(
        store.update_profile("p1", &bad),
        Err(ProfileError::Invalid(_))
    ));
    assert_eq!(store.get_profile("p1").unwrap(), Some(want));
    assert_eq!(store.update_profile("nope", &updates).unwrap(), None);
    assert!(store.delete_profile("p1").unwrap());
    assert!(!store.delete_profile("p1").unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(
            (mode(&nested), mode(&nested.join("profiles.json"))),
            (0o700, 0o600)
        );
    }
}

/// Profiles hold logins.
#[cfg(unix)]
#[test]
fn profiles_that_others_could_read_are_taken_from_them() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("profiles.json");
    fs::write(&file, "[]").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let store = store(dir.path());
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(store.list_profiles(None).unwrap(), []);
}

#[test]
fn a_store_that_cannot_be_used() {
    let new = || profile("p", "a", ProfileVisibility::Private);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    for bad in ["{not json", "{}", "[{}]", "[1]"] {
        std::fs::write(&path, bad).unwrap();
        let error = store(dir.path()).list_profiles(None).unwrap_err();
        assert!(
            matches!(error, ProfileError::Corrupt { .. }),
            "{bad}: {error}"
        );
        assert!(store(dir.path()).create_profile(new()).is_err());
    }
    std::fs::remove_file(&path).unwrap();
    let nan = ConnectionProfile {
        created_at: f64::NAN,
        ..new()
    };
    assert!(matches!(
        store(dir.path()).create_profile(nan),
        Err(ProfileError::Invalid(_))
    ));
    assert!(!path.exists());

    // Something in the way of the temporary file, then of the directory.
    std::fs::create_dir(dir.path().join("profiles.tmp")).unwrap();
    let error = store(dir.path()).create_profile(new()).unwrap_err();
    assert!(matches!(error, ProfileError::Io { .. }), "{error}");
    assert!(!path.exists());
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    assert!(store(&blocker.join("nested"))
        .create_profile(new())
        .is_err());
}

#[test]
fn a_copy_keeps_the_origin_of_the_address_while_an_export_names_it() {
    let inferred = load("").unwrap();
    let url = &inferred.server.public_base_url;
    let named = load(&format!("[server]\npublic_base_url = {url:?}")).unwrap();
    assert!(!inferred.clone().server.names_public_address());
    assert!(named.server.names_public_address());
    assert_eq!(inferred.server.to_value(), named.server.to_value());
    let exported = UtermServerConfig::from_value(&inferred.to_value()).unwrap();
    assert_eq!(exported.server, named.server);
}

fn scalar() -> impl Strategy<Value = ConfigValue> {
    prop_oneof![
        Just(ConfigValue::Null),
        any::<bool>().prop_map(ConfigValue::Bool),
        any::<i64>().prop_map(ConfigValue::Int),
        any::<f64>().prop_map(ConfigValue::Float),
        ".{0,12}".prop_map(ConfigValue::Str),
        "(https?://)?(localhost|[a-z]{1,5})(:[0-9]{1,5})?".prop_map(ConfigValue::Str),
    ]
}

/// A document that names real settings, with any values.
fn document() -> impl Strategy<Value = Table> {
    let ConfigValue::Table(defaults) = UtermServerConfig::default().to_value() else {
        panic!("not a table");
    };
    let mut paths: Vec<(String, Option<String>)> = Vec::new();
    for (key, value) in &defaults {
        paths.push((key.clone(), None));
        let inner = value.as_table().into_iter().flat_map(Table::keys);
        paths.extend(inner.map(|name| (key.clone(), Some(name.clone()))));
    }
    let setting = (prop::sample::select(paths), scalar());
    prop::collection::vec(setting, 0..4).prop_map(|settings| {
        let mut document = Table::new();
        for ((key, inner), value) in settings {
            let Some(inner) = inner else {
                document.insert(key, value);
                continue;
            };
            let entry = document
                .entry(key)
                .or_insert(ConfigValue::Table(Table::new()));
            if let ConfigValue::Table(table) = entry {
                table.insert(inner, value);
            }
        }
        document
    })
}

proptest! {
    /// Whatever is accepted is a config that reads back as itself, and whose
    /// numbers can be used.
    #[test]
    fn accepted_configs_round_trip(document in document()) {
        let Ok(config) = config_from_mapping(&document, &LoadOptions::default()) else {
            return Ok(());
        };
        let settings = config.to_value();
        let again = UtermServerConfig::from_value(&settings).unwrap();
        prop_assert_eq!(again.to_value(), settings);
        prop_assert!(again.server.names_public_address());
        let mut expected = config.clone();
        expected.server.assumed_base_url = None;
        prop_assert_eq!(again, expected);
        prop_assert!(config.browser_rate_limit_per_sec.is_finite());
        prop_assert!(config.auth.webhook_idp_timeout_s.is_finite());
        prop_assert!(config.max_workers >= 1);
        prop_assert!(config.ui.app_path.starts_with('/') && !config.ui.app_path.starts_with("//"));
    }

    /// An accepted session id is a safe file name.
    #[test]
    fn session_ids_are_file_names(id in "\\PC{0,40}") {
        if let Ok(session) = session(&json!({"session_id": id})) {
            let id = session.session_id;
            prop_assert!(!id.is_empty() && id.len() <= MAX_SESSION_ID_BYTES);
            prop_assert!(!id.contains(['/', '\\', '.', '\0', ' ']));
        }
    }

    /// A cleartext URL that is accepted has a loopback host for the client
    /// too.
    #[test]
    fn cleartext_stays_on_loopback(
        url in "(?i)http:/{1,3}([a-z:@\\\\#?/]{0,6}(localhost|127\\.0\\.0\\.1|\\[::1\\])?[a-z:@\\\\#?/.]{0,6})",
    ) {
        if require_secure_url(Some(&url), "f").is_ok() {
            let parsed = ::url::Url::parse(&url).unwrap();
            let host = parsed.host_str().unwrap();
            let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
            prop_assert!(local || host.ends_with(".localhost"), "{url}");
        }
    }

    #[test]
    fn any_text_is_refused_or_read(text in "(\\PC|\n){0,200}") {
        let _ = load(&text);
    }
}
