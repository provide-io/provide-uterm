// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The development token.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::super::devidp::token_path_from;
use super::super::*;
use super::{clock, loopback, NOW_S};
use crate::serverconfig::{AuthConfig, Secret};

fn options(path: PathBuf) -> DevIdpOptions {
    DevIdpOptions {
        token_path: Some(path),
        clock: clock(),
        ..DevIdpOptions::default()
    }
}

#[tokio::test]
async fn the_token_is_written_and_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache/uterm/dev_token");
    let mut auth = AuthConfig {
        mode: "dev_token".to_owned(),
        ..AuthConfig::default()
    };
    let mut options = options(path.clone());
    options.tenant = Some("acme".to_owned());
    let token = setup_dev_idp(&mut auth, &options).unwrap();
    assert_eq!(auth.mode, "jwt");
    assert_eq!(read_dev_token(Some(&path)), Some(token.clone()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&path), mode(path.parent().unwrap())), (0o600, 0o700));
    }
    let left = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1, "no temporary file");
    let provider = LocalIdentityProvider::new(auth.clone(), None, loopback(), clock(), None);
    let principal = provider.principal_from_jwt(token.expose()).await.unwrap();
    assert_eq!(
        (
            principal.subject_id.as_str(),
            principal.tenant_id.as_deref()
        ),
        ("dev-user", Some("acme"))
    );
    assert_eq!(principal.claims["exp"].as_i64(), Some(NOW_S + 86_400));
    // Each start has its own secret, so an old token is no good.
    let mut second = AuthConfig {
        mode: "dev_token".to_owned(),
        ..AuthConfig::default()
    };
    setup_dev_idp(&mut second, &options).unwrap();
    let provider = LocalIdentityProvider::new(second, None, loopback(), clock(), None);
    let error = provider
        .principal_from_jwt(token.expose())
        .await
        .unwrap_err();
    assert_eq!(error, JwtError::InvalidSignature);
}

#[test]
fn a_failure_leaves_the_settings_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    for path in [
        file.join("token"),
        dir.path().to_path_buf(),
        PathBuf::from("/"),
    ] {
        let mut auth = AuthConfig {
            mode: "dev_token".to_owned(),
            worker_bearer_token: Some(Secret::from("w")),
            ..AuthConfig::default()
        };
        let before = auth.clone();
        let error = setup_dev_idp(&mut auth, &options(path)).unwrap_err();
        assert!(matches!(error, DevIdpError::Write { .. }), "{error}");
        assert_eq!(auth, before);
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_ne!(format!("{:?}", DevIdpOptions::default()).len(), 0);
}

#[test]
fn reading_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token");
    assert_eq!(read_dev_token(Some(&path)), None);
    assert_eq!(read_dev_token(Some(dir.path())), None);
    for (text, token) in [(" t \n", Some("t")), ("  ", None)] {
        std::fs::write(&path, text).unwrap();
        assert_eq!(read_dev_token(Some(&path)), token.map(Secret::from));
    }
}

#[test]
fn where_the_token_is() {
    let some = |text: &str| Some(PathBuf::from(text));
    let home = || some("/home/u");
    assert_eq!(
        token_path_from(Some(Path::new("/x")), some("/e"), home()),
        some("/x")
    );
    assert_eq!(token_path_from(None, some("/e"), home()), some("/e"));
    assert_eq!(
        token_path_from(None, some(""), home()),
        some("/home/u/.cache/uterm/dev_token")
    );
    assert_eq!(token_path_from(None, None, None), None);
    assert!(dev_token_path(Some(Path::new("/x"))).is_some());
    let _: Arc<dyn crate::hub::Clock> = DevIdpOptions::default().clock;
}

/// Workers must present a token: a set one is kept, and a blank one is as good
/// as none.
#[test]
fn a_blank_worker_token_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    for (configured, kept) in [(None, false), (Some(""), false), (Some("w"), true)] {
        let mut auth = AuthConfig {
            mode: "dev_token".to_owned(),
            worker_bearer_token: configured.map(Secret::from),
            ..AuthConfig::default()
        };
        setup_dev_idp(&mut auth, &options(dir.path().join("token"))).unwrap();
        let token = auth.worker_bearer_token.unwrap();
        assert_eq!(token.expose() == "w", kept);
        // 32 random bytes in base64.
        assert!(kept || token.expose().len() == 43);
    }
}

#[test]
fn telemetry_reports_the_path_source_without_the_filename() {
    // Isolate the environment and global logging sink from the rest of the suite.
    const CHILD: &str = "UTERM_TEST_PATH_SOURCE_DIR";
    const NAME: &str = "example-local-file";
    if let Some(root) = std::env::var_os(CHILD) {
        let dir = PathBuf::from(root);
        assert_eq!(dev_token_path(None), Some(dir.join(NAME)));
        provide_telemetry::set_log_output(std::fs::File::create(dir.join("events")).unwrap());
        provide_telemetry::configure_logging(provide_telemetry::LoggingConfig {
            level: "INFO".to_owned(),
            ..Default::default()
        });
        let mut auth = AuthConfig {
            mode: "dev_token".to_owned(),
            ..AuthConfig::default()
        };
        setup_dev_idp(&mut auth, &DevIdpOptions::default()).unwrap();
        provide_telemetry::clear_log_output();
        return;
    }

    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("telemetry_reports_the_path_source_without_the_filename")
        .env(CHILD, dir)
        .env("HOME", dir)
        .env("XDG_CACHE_HOME", dir)
        .env("XDG_CONFIG_HOME", dir)
        .env(DEV_TOKEN_PATH_ENV, dir.join(NAME))
        .status()
        .unwrap();
    assert!(status.success());
    assert!(dir.join(NAME).is_file());
    let logs = std::fs::read_to_string(dir.join("events")).unwrap();
    assert!(logs.contains("dev_idp_token_issued source=UTERM_DEV_TOKEN_PATH"));
    assert!(!logs.contains(NAME));
}
