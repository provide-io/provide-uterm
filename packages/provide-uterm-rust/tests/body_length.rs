// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How long the body of a request may be, to the server and to the manager,
//! whether its length is said or not.

#![cfg(test)]

mod server_support;

use std::net::SocketAddr;

use provide_uterm::manager::{self, Environment, ManagerConfig, ManagerOptions};
use provide_uterm::server::MAX_BODY_BYTES;
use serde_json::Value;
use server_support::{config, golden, within, TestServer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

const MANAGER_TOKEN: &str = "manager-token-of-the-length-test"; // pragma: allowlist secret
/// Of a body that comes in chunks.
const CHUNK: usize = 65_536;

/// Sends the request of a row and returns the status and the body answered.
async fn send(address: SocketAddr, row: &Value, token: &str) -> (u16, String) {
    let field = |name: &str| row[name].as_str().unwrap();
    let (before, after) = (field("before"), field("after"));
    let length = usize::try_from(row["bytes"].as_u64().unwrap()).unwrap();
    let filling = "a".repeat(length - before.len() - after.len());
    let body = [before, &filling, after].concat();

    let mut request = format!(
        "{} {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\n",
        field("method"),
        field("path"),
    );
    if !row["who"].is_null() {
        request.extend(["Authorization: Bearer ", token, "\r\n"]);
    }
    let mut bytes = request.into_bytes();
    if row["declared"] == true {
        bytes.extend(format!("Content-Length: {length}\r\n\r\n{body}").bytes());
    } else {
        bytes.extend(b"Transfer-Encoding: chunked\r\n\r\n");
        for chunk in body.as_bytes().chunks(CHUNK) {
            bytes.extend(format!("{:x}\r\n", chunk.len()).bytes());
            bytes.extend(chunk);
            bytes.extend(b"\r\n");
        }
        bytes.extend(b"0\r\n\r\n");
    }
    let mut stream = within(TcpStream::connect(address)).await.unwrap();
    within(stream.write_all(&bytes)).await.unwrap();
    let mut answer = String::new();
    within(stream.read_to_string(&mut answer)).await.unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

#[tokio::test]
async fn a_body_that_is_too_long_is_refused_before_anything_else() {
    let golden = golden("jsonnesting");
    assert_eq!(golden["max_body_bytes"], MAX_BODY_BYTES);
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");

    let directory = tempfile::tempdir().unwrap();
    let place = |name: &str| directory.path().join(name).display().to_string();
    let manager_config = ManagerConfig {
        port: 0,
        state_file: place("state.json"),
        log_dir: place("logs"),
        timeseries_dir: place("metrics"),
        ..ManagerConfig::default()
    };
    let vars = [(
        manager_config.auth_token_env_var.clone(),
        MANAGER_TOKEN.to_owned(),
    )];
    let options = ManagerOptions {
        environment: Environment::Fixed(vars.into()),
        ..ManagerOptions::default()
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let (ready, address) = oneshot::channel();
    let managing = tokio::spawn(manager::run_until(
        manager_config,
        options,
        async move {
            let _ = stopped.await;
        },
        move |address| ready.send(address).unwrap(),
    ));
    let manager_address = within(address).await.unwrap();

    let rows = golden["lengths"].as_array().unwrap();
    assert_eq!(rows.len(), 28);
    let mut differ = Vec::new();
    for row in rows {
        let (address, token) = match row["app"].as_str().unwrap() {
            "server" => (server.address, server.tokens.admin.as_str()),
            _ => (manager_address, MANAGER_TOKEN),
        };
        let (status, body) = send(address, row, token).await;
        let answer = row.get("answer");
        let is_same = answer.is_none_or(|answer| {
            serde_json::from_str::<Value>(&body).is_ok_and(|body| body == *answer)
        });
        if row["status"] != status || !is_same {
            differ.push(format!("{row}\nis answered {status} {body:.300}"));
        }
    }
    drop(stop);
    within(managing).await.unwrap().unwrap();
    server.stop().await;
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
}
