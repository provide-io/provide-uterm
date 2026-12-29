// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Standalone manager logging and isolation of embedded hosts.

use std::net::Ipv4Addr;
use std::process::Stdio;
use std::time::Duration;

use provide_uterm::manager::{run_until, ManagerConfig, ManagerOptions};
use serde::Deserialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

#[derive(Deserialize)]
struct Case {
    value: String,
    level: String,
}

#[derive(Deserialize)]
struct Cases {
    log_levels: Vec<Case>,
    invalid_log_levels: Vec<Option<String>>,
}

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn cases() -> TestResult<Cases> {
    let text = std::fs::read_to_string("../../spec/manager_log_levels.json")?;
    Ok(serde_json::from_str(&text)?)
}

async fn standalone(args: &[&str], default: &str) -> TestResult<Option<String>> {
    let home = tempfile::tempdir()?;
    let address = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_uterm-manager"))
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("UTERM_DEV_TOKEN_PATH", home.path().join("token"))
        .env("PROVIDE_LOG_LEVEL", default)
        .env("TOKIO_WORKER_THREADS", "2")
        .args([
            "--host",
            &address.ip().to_string(),
            "--port",
            &address.port().to_string(),
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    timeout(Duration::from_secs(15), async {
        loop {
            if let Some(status) = child.try_wait()? {
                let out = child.wait_with_output().await?;
                assert!(!status.success());
                assert!(String::from_utf8_lossy(&out.stderr).contains("log_level"));
                return Ok(None);
            }
            if let Ok(mut socket) = TcpStream::connect(address).await {
                socket
                    .write_all(
                        b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                let mut reply = String::new();
                socket.read_to_string(&mut reply).await?;
                assert!(reply.starts_with("HTTP/1.1 200"));
                child.start_kill()?;
                let out = child.wait_with_output().await?;
                return Ok(Some(String::from_utf8([out.stdout, out.stderr].concat())?));
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn standalone_filters_startup_at_the_selected_level() -> TestResult<()> {
    for row in cases()?.log_levels {
        let show = matches!(row.level.as_str(), "TRACE" | "DEBUG" | "INFO");
        let contrary = if show { "ERROR" } else { "INFO" };
        let logs = standalone(&["--log-level", &row.value], contrary)
            .await?
            .ok_or("manager exited early")?;
        assert_eq!(
            logs.contains("swarm_manager_starting"),
            show,
            "{}",
            row.value
        );
    }
    for (level, show) in [("INFO", true), ("ERROR", false)] {
        let logs = standalone(&[], level)
            .await?
            .ok_or("manager exited early")?;
        assert_eq!(logs.contains("swarm_manager_starting"), show);
    }
    Ok(())
}

#[tokio::test]
async fn standalone_rejects_invalid_or_missing_levels_before_serving() -> TestResult<()> {
    for value in cases()?.invalid_log_levels {
        let mut args = vec!["--log-level"];
        args.extend(value.as_deref());
        assert!(standalone(&args, "INFO").await?.is_none(), "{args:?}");
    }
    Ok(())
}

#[tokio::test]
async fn embedded_manager_keeps_the_hosts_level_and_sink() {
    // Only this test uses telemetry in this integration test process.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs");
    provide_telemetry::set_log_output(std::fs::File::create(&path).unwrap());
    provide_telemetry::configure_logging(provide_telemetry::LoggingConfig {
        level: "INFO".to_owned(),
        ..Default::default()
    });
    let config = ManagerConfig {
        host: Ipv4Addr::LOCALHOST.to_string(),
        port: 0,
        log_level: "critical".to_owned(),
        ..Default::default()
    };
    run_until(
        config,
        ManagerOptions::default(),
        std::future::ready(()),
        |_| (),
    )
    .await
    .unwrap();
    provide_telemetry::clear_log_output();
    let logs = std::fs::read_to_string(path).unwrap();
    assert!(logs.contains("swarm_manager_starting"));
    assert!(logs.contains("swarm_manager_stopping"));
}
