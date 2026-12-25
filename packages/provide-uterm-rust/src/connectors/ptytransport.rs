// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A local command in a PTY, as a transport.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pty_process::{Command, OwnedReadPty, OwnedWritePty, Size};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::timeout;

use super::base::lock;
use super::LOGGER;
use crate::processgroup::{self, GroupSignal};
use crate::pty::{child_environment, validate_args, Additions, FORK};
use crate::transports::{
    close_from_io_error, CloseInitiator, ConnectOptions, ConnectionTransport, TransportClose,
    TransportClosedError, TransportError, TransportFuture,
};

const DEFAULT_SHELL: &str = "/bin/sh";
/// Most bytes read at once, whatever is asked for.
const MAX_READ: usize = 32 * 1024;
/// How long a killed child gets to be reaped before `disconnect` returns. One
/// stuck in the kernel longer is reaped by the runtime when it does end.
const REAP_WAIT: Duration = Duration::from_secs(5);

/// Runs a command on a terminal of its own, whose output is what is received
/// and whose input is what is sent. Echo is left on, as a shell expects.
///
/// The child runs as this process does, but learns little of its environment,
/// which holds secrets; who may name the command is the server's to decide. It and its process group are killed
/// when the transport disconnects or is dropped.
#[derive(Debug)]
pub struct PtyTransport {
    command: Vec<String>,
    live: Mutex<Option<Arc<Live>>>,
}

#[derive(Debug)]
struct Live {
    reader: tokio::sync::Mutex<OwnedReadPty>,
    writer: tokio::sync::Mutex<OwnedWritePty>,
    write_timeout: Duration,
    child: Mutex<Option<Child>>,
    /// Turns true when this side ends it, to wake whoever waits.
    over: watch::Sender<bool>,
}

/// Kills the child and its process group, and answers the group's number.
fn kill(child: &mut Child) -> Option<i32> {
    // Unreaped, the child keeps its pid, so the signal cannot stray. It leads
    // its session, so the group is its own.
    let group = child.id().and_then(|pid| i32::try_from(pid).ok());
    if let Some(group) = group {
        let _ = processgroup::signal(group, GroupSignal::Kill);
    }
    let _ = child.start_kill();
    group
}

/// Reaps a child that was killed, and sees to whoever the kill missed.
async fn bury(mut child: Child, group: Option<i32>) {
    if timeout(REAP_WAIT, child.wait()).await.is_err() {
        provide_telemetry::get_logger(Some(LOGGER))
            .warn("shell_child_outlived_kill; leaving it to be reaped later");
    } else if let Some(group) = group {
        processgroup::kill_the_rest(group).await;
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(mut child) = lock(&self.child).take() {
            let group = kill(&mut child);
            // Without a runtime there is nobody to wait for it.
            if let Ok(runtime) = Handle::try_current() {
                runtime.spawn(bury(child, group));
            }
        }
    }
}

fn io_error(error: pty_process::Error) -> io::Error {
    match error {
        pty_process::Error::Io(error) => error,
        pty_process::Error::Rustix(error) => error.into(),
        other => io::Error::other(other.to_string()),
    }
}

impl PtyTransport {
    /// Will run `command`, or `$SHELL`, or `/bin/sh`.
    #[must_use]
    pub fn new(command: Vec<String>) -> Self {
        Self {
            command,
            live: Mutex::new(None),
        }
    }

    fn argv(&self, shell: Option<String>) -> Vec<String> {
        if !self.command.is_empty() {
            return self.command.clone();
        }
        let shell = shell.filter(|shell| !shell.is_empty());
        vec![shell.unwrap_or_else(|| DEFAULT_SHELL.to_owned())]
    }

    fn spawn(&self, options: &ConnectOptions) -> Result<Live, TransportError> {
        let argv = self.argv(std::env::var("SHELL").ok());
        let refused = |reason: String| TransportError::InvalidParameter {
            name: "command",
            reason,
        };
        validate_args(&argv).map_err(|error| refused(error.to_string()))?;
        let (program, args) = argv
            .split_first()
            .filter(|(program, _)| !program.is_empty())
            .ok_or_else(|| refused("must not be empty".to_owned()))?;
        if options.cols == 0 || options.rows == 0 {
            return Err(TransportError::InvalidParameter {
                name: "cols, rows",
                reason: "must be at least 1".to_owned(),
            });
        }
        let failed = |error| TransportError::Connect {
            target: program.clone(),
            source: io_error(error).into(),
        };
        let command = Command::new(program)
            .args(args)
            .env_clear()
            .envs(child_environment(std::env::vars_os(), Additions::default()))
            .kill_on_drop(true);
        let (pty, child) = {
            // No other child may inherit this terminal: see `FORK`.
            let _guard = lock(&FORK);
            let (pty, pts) = pty_process::open().map_err(failed)?;
            pty.resize(Size::new(options.rows, options.cols))
                .map_err(failed)?;
            (pty, command.spawn(pts).map_err(failed)?)
        };
        let (reader, writer) = pty.into_split();
        Ok(Live {
            reader: tokio::sync::Mutex::new(reader),
            writer: tokio::sync::Mutex::new(writer),
            write_timeout: options.write_timeout,
            child: Mutex::new(Some(child)),
            over: watch::Sender::new(false),
        })
    }

    fn live(&self) -> Result<Arc<Live>, TransportError> {
        lock(&self.live).clone().ok_or(TransportError::NotConnected)
    }

    /// Ends `ending`, if it is still what is running.
    async fn end(&self, ending: &Arc<Live>) {
        {
            let mut live = lock(&self.live);
            if live.as_ref().is_some_and(|live| Arc::ptr_eq(live, ending)) {
                *live = None;
            }
        }
        ending.over.send_replace(true);
        let child = lock(&ending.child).take();
        if let Some(mut child) = child {
            let group = kill(&mut child);
            // A task of its own, as whoever disconnects may stop waiting.
            let _ = tokio::spawn(bury(child, group)).await;
        }
    }
}

/// Resolves once this side has ended the connection.
async fn ended(live: &Live) -> TransportError {
    let mut over = live.over.subscribe();
    let _ = over.wait_for(|over| *over).await;
    let close = TransportClose::new(CloseInitiator::Local).with_reason("disconnected");
    TransportClosedError::new("connection closed", close).into()
}

impl ConnectionTransport for PtyTransport {
    /// Starts the command. There is no host to connect to; the options give
    /// the terminal's size.
    fn connect<'a>(
        &'a self,
        _: &'a str,
        _: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            self.disconnect().await?;
            let live = Arc::new(self.spawn(options)?);
            *lock(&self.live) = Some(live);
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            if let Ok(live) = self.live() {
                self.end(&live).await;
            }
            Ok(())
        })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let writing = async {
                let mut writer = live.writer.lock().await;
                writer.write_all(data).await
            };
            let failed = tokio::select! {
                biased;
                error = ended(&live) => return Err(error),
                written = timeout(live.write_timeout, writing) => match written {
                    Ok(Ok(())) => return Ok(()),
                    Ok(Err(error)) => error,
                    // It has stopped reading and its terminal is full.
                    Err(_) => io::ErrorKind::TimedOut.into(),
                },
            };
            self.end(&live).await;
            let close = close_from_io_error(&failed);
            Err(TransportClosedError::new("send failed", close)
                .with_source(failed)
                .into())
        })
    }

    fn receive(&self, max_bytes: usize, within: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            if max_bytes == 0 {
                return Err(TransportError::InvalidParameter {
                    name: "max_bytes",
                    reason: "must be at least 1".to_owned(),
                });
            }
            let live = self.live()?;
            let mut data = vec![0; max_bytes.min(MAX_READ)];
            let reading = async { live.reader.lock().await.read(&mut data).await };
            // A read that is dropped has taken nothing.
            let read = tokio::select! {
                // First, as ending it ends the reading too.
                biased;
                error = ended(&live) => return Err(error),
                read = timeout(within, reading) => read,
            };
            match read {
                Err(_) => Ok(Vec::new()),
                Ok(Ok(size)) if size > 0 => {
                    data.truncate(size);
                    Ok(data)
                }
                // The end of the terminal: end of file on macOS, EIO on Linux.
                // Its far end is the child.
                Ok(_) => {
                    self.end(&live).await;
                    let close =
                        TransportClose::new(CloseInitiator::Remote).with_reason("child exited");
                    Err(TransportClosedError::new("connection closed", close).into())
                }
            }
        })
    }

    fn is_connected(&self) -> bool {
        lock(&self.live).is_some()
    }
}

#[cfg(test)]
impl PtyTransport {
    pub(super) fn argv_with(&self, shell: Option<&str>) -> Vec<String> {
        self.argv(shell.map(str::to_owned))
    }

    pub(super) fn child_pid(&self) -> Option<u32> {
        let live = self.live().ok()?;
        let child = lock(&live.child);
        child.as_ref().and_then(Child::id)
    }
}
