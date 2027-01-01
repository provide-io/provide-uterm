// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Test driver for tests/interop/worker.py.
#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), provide_uterm::bridge::BoxError> {
    use provide_uterm::persistent_worker::WorkerOptions;
    use serde_json::json;
    use std::io::{BufRead, Write};
    let mut args = std::env::args().skip(1);
    let host = WorkerOptions::new(
        "outside",
        args.next().ok_or("missing socket")?,
        args.collect(),
    )
    .start()
    .await?;
    let mut events = host.attachment_changes();
    let (tx, mut commands) = tokio::sync::mpsc::channel(8);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let mut out = std::io::stdout();
    writeln!(out, "{}", json!({"event":"ready"}))?;
    loop {
        let command = tokio::select! {
            attached=events.recv()=>{
                writeln!(out,"{}",json!({"event":"attach","attached":attached?}))?;
                continue;
            }
            cmd=commands.recv()=>cmd,
        };
        match command.as_deref() {
            Some("send") => host.send_bytes(b"H").await?,
            Some("snapshot") => {
                let mut value = serde_json::to_value(host.snapshot())?;
                value["event"] = "snapshot".into();
                writeln!(out, "{value}")?;
            }
            Some("prompt") => {
                let answer = host
                    .prompt("Choose?", std::time::Duration::from_secs(10))
                    .await?;
                writeln!(out, "{}", json!({"event":"key","key":answer}))?;
            }
            Some("stop") => {
                host.send_bytes(b"Q").await?;
                break;
            }
            _ => return Err("invalid command".into()),
        }
    }
    let code = host.wait().await?;
    writeln!(out, "{}", json!({"event":"exit","code":code}))?;
    Ok(())
}
#[cfg(not(unix))]
fn main() {}
