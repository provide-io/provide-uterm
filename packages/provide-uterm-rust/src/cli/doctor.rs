// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm doctor` — environment and installation diagnostics.
//!
//! Port of `provide.uterm.cli.doctor`: checks runtime version, PTY support,
//! embedded server readiness, frontend assets, default port availability, and
//! dev-token file permissions. Exits 0 unless a required check failed.

use std::fmt;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;

use clap::Args;

use super::{CliError, Console};
use crate::defaults::{SERVER_HOST, SERVER_PORT};
use crate::serverauth::dev_token_path;

/// Environment variable pointing to a built frontend directory, if configured.
const FRONTEND_DIR_ENV: &str = "UTERM_FRONTEND_DIR";

/// Arguments of `uterm doctor`.
#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct DoctorArgs {
    /// Server port to check for availability
    #[arg(long, default_value_t = SERVER_PORT)]
    pub port: u16,
    /// Print a machine-readable diagnostic report
    #[arg(long)]
    pub json: bool,
}

impl Default for DoctorArgs {
    fn default() -> Self {
        Self {
            port: SERVER_PORT,
            json: false,
        }
    }
}

/// Outcome of a single diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// Check passed.
    Pass,
    /// Non-fatal issue or optional feature unavailable.
    Warn,
    /// Required dependency or check failed.
    Fail,
}

impl CheckStatus {
    /// Upper-case label used in formatted reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

impl fmt::Display for CheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of a single diagnostic check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCheck {
    /// Short identifier of the subsystem checked.
    pub name: String,
    /// Outcome status.
    pub status: CheckStatus,
    /// Human-readable diagnostic detail.
    pub detail: String,
}

impl DoctorCheck {
    fn new(name: impl Into<String>, status: CheckStatus, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status,
            detail: detail.into(),
        }
    }
}

fn check_runtime() -> DoctorCheck {
    DoctorCheck::new(
        "runtime",
        CheckStatus::Pass,
        format!("provide-uterm {} (rust)", crate::VERSION),
    )
}

#[cfg(unix)]
fn check_pty_support() -> DoctorCheck {
    let system = portable_pty::native_pty_system();
    match system.openpty(portable_pty::PtySize::default()) {
        Ok(_pair) => DoctorCheck::new("pty", CheckStatus::Pass, "POSIX PTY allocation works"),
        Err(error) => DoctorCheck::new(
            "pty",
            CheckStatus::Warn,
            format!("PTY unavailable: {error}"),
        ),
    }
}

#[cfg(not(unix))]
fn check_pty_support() -> DoctorCheck {
    DoctorCheck::new("pty", CheckStatus::Warn, "PTY unavailable on this platform")
}

fn check_server_package() -> DoctorCheck {
    DoctorCheck::new(
        "server",
        CheckStatus::Pass,
        format!(
            "provide-uterm {} (embedded HTTP/WS server ready)",
            crate::VERSION
        ),
    )
}

fn check_frontend_assets_at(dir: Option<&Path>) -> DoctorCheck {
    let Some(dir) = dir.filter(|path| !path.as_os_str().is_empty()) else {
        return DoctorCheck::new(
            "frontend",
            CheckStatus::Warn,
            "frontend assets directory not configured (UI disabled; API-only mode still works)",
        );
    };
    let has_manifest = dir.join("vite-manifest.json").is_file()
        || dir.join(".vite").join("manifest.json").is_file();
    if has_manifest {
        DoctorCheck::new(
            "frontend",
            CheckStatus::Pass,
            "built frontend assets present",
        )
    } else {
        DoctorCheck::new(
            "frontend",
            CheckStatus::Warn,
            format!(
                "no Vite manifest in {} (UI disabled; API-only mode still works)",
                dir.display()
            ),
        )
    }
}

fn check_frontend_assets() -> DoctorCheck {
    let env_dir = std::env::var_os(FRONTEND_DIR_ENV).map(std::path::PathBuf::from);
    check_frontend_assets_at(env_dir.as_deref())
}

fn check_port_available(port: u16, host: &str) -> DoctorCheck {
    match TcpListener::bind((host, port)) {
        Ok(listener) => {
            drop(listener);
            DoctorCheck::new(
                "port",
                CheckStatus::Pass,
                format!("{host}:{port} is available"),
            )
        }
        Err(error) => DoctorCheck::new(
            "port",
            CheckStatus::Warn,
            format!("{host}:{port} in use ({error})"),
        ),
    }
}

/// Checks permissions of the dev-token file at `path` (exposed for testing).
#[must_use]
pub fn check_dev_token_permissions_at(path: Option<&Path>) -> DoctorCheck {
    let Some(path) = path else {
        return DoctorCheck::new(
            "dev-token",
            CheckStatus::Warn,
            "no home directory for dev token",
        );
    };
    match std::fs::metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => DoctorCheck::new(
            "dev-token",
            CheckStatus::Pass,
            format!(
                "{} not present (created on `uterm server` start)",
                path.display()
            ),
        ),
        Err(error) => DoctorCheck::new(
            "dev-token",
            CheckStatus::Warn,
            format!("cannot stat {}: {error}", path.display()),
        ),
        Ok(metadata) => check_dev_token_mode(path, &metadata),
    }
}

#[cfg(unix)]
fn check_dev_token_mode(path: &Path, metadata: &std::fs::Metadata) -> DoctorCheck {
    use std::os::unix::fs::PermissionsExt as _;

    let mode = metadata.permissions().mode() & 0o7777;
    if mode & 0o077 != 0 {
        DoctorCheck::new(
            "dev-token",
            CheckStatus::Warn,
            format!(
                "{} has mode {mode:04o}; tighten with `chmod 600 {}`",
                path.display(),
                path.display()
            ),
        )
    } else {
        DoctorCheck::new(
            "dev-token",
            CheckStatus::Pass,
            format!("{} (mode {mode:04o})", path.display()),
        )
    }
}

#[cfg(not(unix))]
fn check_dev_token_mode(path: &Path, _metadata: &std::fs::Metadata) -> DoctorCheck {
    DoctorCheck::new(
        "dev-token",
        CheckStatus::Pass,
        format!("{} present", path.display()),
    )
}

/// Runs all `uterm doctor` diagnostic checks and returns their results.
#[must_use]
pub fn run_doctor_checks(port: u16) -> Vec<DoctorCheck> {
    let token_path = dev_token_path(None);
    vec![
        check_runtime(),
        check_pty_support(),
        check_server_package(),
        check_frontend_assets(),
        check_port_available(port, SERVER_HOST),
        check_dev_token_permissions_at(token_path.as_deref()),
    ]
}

/// Formats diagnostic checks into a concise pass/warn/fail table.
#[must_use]
pub fn format_doctor_report(checks: &[DoctorCheck]) -> String {
    let name_width = checks
        .iter()
        .map(|check| check.name.len())
        .max()
        .unwrap_or(8);
    checks
        .iter()
        .map(|check| {
            format!(
                "[{:<4}] {:<name_width$}  {}",
                check.status.as_str(),
                check.name,
                check.detail
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Executes `uterm doctor` and returns `Ok(())` unless a required check failed.
pub(super) fn run_doctor(args: &DoctorArgs, console: &Console) -> Result<(), CliError> {
    let checks = run_doctor_checks(args.port);
    let ok = checks.iter().all(|check| check.status != CheckStatus::Fail);
    if args.json {
        let rows: Vec<_> = checks
            .iter()
            .map(|check| {
                serde_json::json!({
                    "name": check.name,
                    "status": check.status.as_str(),
                    "message": check.detail,
                })
            })
            .collect();
        console.line(&serde_json::json!({"ok": ok, "checks": rows}).to_string())?;
    } else {
        console.line(&format_doctor_report(&checks))?;
    }
    if !ok {
        return Err(CliError::Reported);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn report_formatting_aligns_columns() {
        let checks = vec![
            DoctorCheck::new("pty", CheckStatus::Pass, "ok"),
            DoctorCheck::new("dev-token", CheckStatus::Warn, "loose"),
        ];
        let report = format_doctor_report(&checks);
        assert_eq!(report, "[PASS] pty        ok\n[WARN] dev-token  loose");
    }

    #[test]
    fn port_check_detects_in_use_and_available() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let busy = check_port_available(port, "127.0.0.1");
        assert_eq!(busy.status, CheckStatus::Warn);
        assert!(busy.detail.contains("in use"));
        drop(listener);
        let free = check_port_available(port, "127.0.0.1");
        assert_eq!(free.status, CheckStatus::Pass);
        assert!(free.detail.contains("is available"));
    }

    #[cfg(unix)]
    #[test]
    fn dev_token_permission_check_flags_world_readable() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing_token");
        let missing_check = check_dev_token_permissions_at(Some(&missing));
        assert_eq!(missing_check.status, CheckStatus::Pass);

        let token_file = dir.path().join("dev_token");
        std::fs::write(&token_file, "tok").unwrap();
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let warn = check_dev_token_permissions_at(Some(&token_file));
        assert_eq!(warn.status, CheckStatus::Warn);
        assert!(warn.detail.contains("chmod 600"));

        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let ok = check_dev_token_permissions_at(Some(&token_file));
        assert_eq!(ok.status, CheckStatus::Pass);
        assert!(ok.detail.contains("0600"));
    }
}
