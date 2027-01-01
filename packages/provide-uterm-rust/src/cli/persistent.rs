// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::{CliError, Console};
use crate::persistent_worker::{attach, WorkerOptions};
use crate::tunnelclient::TtyProxy;
use clap::Args;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(Args)]
pub(super) struct WorkerArgs {
    /// stable worker name
    #[arg(long)]
    id: String,
    /// local Unix socket in a private directory
    #[arg(long)]
    socket: PathBuf,
    /// optional hub origin
    #[arg(long)]
    server: Option<String>,
    /// worker bearer token file
    #[arg(long, requires = "server")]
    token_file: Option<PathBuf>,
    /// executable and its arguments
    #[arg(last = true, required = true, value_name = "CMD")]
    cmd: Vec<String>,
}

#[derive(Args)]
pub(super) struct AttachArgs {
    /// local Unix socket (Ctrl+] detaches)
    #[arg(long)]
    socket: PathBuf,
}

pub(super) async fn worker(args: WorkerArgs, stop: CancellationToken) -> Result<(), CliError> {
    let token = args
        .token_file
        .map(|file| {
            let mut text = String::new();
            let source = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(file)?;
            if !source.metadata()?.is_file() {
                return Err(CliError::Usage("expected regular token file".into()));
            }
            source.take(8195).read_to_string(&mut text)?;
            let value = text
                .strip_suffix("\r\n")
                .or_else(|| text.strip_suffix('\n'))
                .unwrap_or(&text);
            Ok(value.to_owned())
        })
        .transpose()?;
    let options = WorkerOptions {
        id: args.id,
        socket: args.socket,
        command: args.cmd,
        server: args.server,
        token,
    };
    options
        .validate()
        .map_err(|e| CliError::Usage(e.to_string()))?;
    options
        .run(stop)
        .await
        .map_err(|e| CliError::Failed(e.to_string()))
}

pub(super) async fn local(
    args: AttachArgs,
    console: &Console,
    stop: CancellationToken,
) -> Result<(), CliError> {
    let mut stream = attach(&args.socket).await?.into_std()?;
    stream.set_nonblocking(false)?;
    let disconnected = tokio::task::spawn_blocking(move || {
        let tty = TtyProxy::new()?;
        let stdin = io::stdin();
        if stdin.is_terminal() {
            tty.start()?;
        }
        let mut input = stdin.lock();
        let mut output = io::stdout();
        let mut buf = [0; 8192];
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: 100_000_000,
        };
        let mut seen = false;
        let mut writing = false;
        while !stop.is_cancelled() {
            let mut fds = [
                PollFd::new(&stream, PollFlags::IN),
                PollFd::new(&input, PollFlags::IN),
            ];
            // A refused connection has no repaint. Do not consume stdin until accepted.
            let count = if seen { 2 } else { 1 };
            rustix::io::retry_on_intr(|| poll(&mut fds[..count], Some(&tick)))
                .map_err(io::Error::from)?;
            let [socket, keyboard] = fds.map(|fd| !fd.revents().is_empty());
            if socket {
                let n = stream.read(&mut buf)?;
                if n == 0 {
                    if !seen {
                        return Err(CliError::Failed("worker is busy or unavailable".into()));
                    }
                    return Ok(true);
                }
                seen = true;
                output.write_all(&buf[..n])?;
                output.flush()?;
            }
            if keyboard {
                let n = input.read(&mut buf)?;
                let bytes = &buf[..n];
                let end = bytes.iter().position(|&b| b == 0x1d).unwrap_or(n);
                // Darwin can reject socket options after the peer closes.
                // Drain a final repaint before attempting any write setup.
                if end > 0 && !writing {
                    stream.set_write_timeout(Some(std::time::Duration::from_secs(5)))?;
                    writing = true;
                }
                stream.write_all(&bytes[..end])?;
                if n == 0 || end < n {
                    break;
                }
            }
        }
        Ok(false)
    })
    .await
    .map_err(|e| CliError::Failed(e.to_string()))??;
    if disconnected {
        console.err("worker disconnected (program ended or viewer fell behind)\n");
    }
    Ok(())
}
