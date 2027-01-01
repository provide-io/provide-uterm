// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A busy worker closes before the first screen. Later EOF is a visible disconnect.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixListener;
use tokio::process::Command;

#[tokio::test]
async fn attach_reports_initial_and_later_eof() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let path = dir.path().join("s");
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    for (data, success, diagnostic) in [
        ("", false, "worker is busy or unavailable"),
        ("screen", true, "worker disconnected"),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_uterm"))
            .arg("attach")
            .arg("--socket")
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let _keyboard = child.stdin.take();
        let (mut stream, _) =
            tokio::time::timeout(Duration::from_secs(5), listener.accept()).await??;
        stream.write_all(data.as_bytes()).await?;
        drop(stream);
        let result =
            tokio::time::timeout(Duration::from_secs(5), child.wait_with_output()).await??;
        assert_eq!(result.status.success(), success, "{result:?}");
        assert_eq!(result.stdout, data.as_bytes());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(diagnostic),
            "expected {diagnostic}, got {stderr}"
        );
    }
    Ok(())
}
