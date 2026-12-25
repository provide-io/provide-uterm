// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A local command in a PTY, as a transport.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pty_process::{Command, OwnedReadPty, OwnedWritePty, Size};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::base::lock;
use super::LOGGER;
use crate::processgroup::{self, GroupSignal};
use crate::pty::{child_environment, validate_args, Additions, FarEnd, FORK};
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
    /// Nothing once it is over: the terminal is closed then.
    reader: tokio::sync::Mutex<Option<OwnedReadPty>>,
    writer: tokio::sync::Mutex<Option<OwnedWritePty>>,
    write_timeout: Duration,
    /// Dropping it ends the child, as [`Family::supervise`] says.
    stop: Mutex<Option<(oneshot::Sender<()>, JoinHandle<()>)>>,
    #[cfg(test)]
    pid: Option<u32>,
    /// Turns true when this side ends it, to wake whoever waits.
    over: watch::Sender<bool>,
}

/// A child and the process group it leads. Dropping it kills both.
struct Family {
    child: Child,
    group: Option<i32>,
}

impl Family {
    fn new(child: Child) -> Self {
        // It leads its session, so the group is its own.
        let group = child.id().and_then(|pid| i32::try_from(pid).ok());
        Self { child, group }
    }

    /// Waits for the child's end, then lets go of its terminal. When nobody
    /// has a use for the terminal any more, whoever is left is killed.
    async fn supervise(mut self, far_end: FarEnd, mut stop: oneshot::Receiver<()>) {
        let ended = tokio::select! {
            _ = self.child.wait() => true,
            _ = &mut stop => false,
        };
        far_end.let_go();
        if ended {
            let _ = stop.await;
        }
        self.kill();
        if timeout(REAP_WAIT, self.child.wait()).await.is_err() {
            provide_telemetry::get_logger(Some(LOGGER))
                .warn("shell_child_outlived_kill; leaving it to be reaped later");
        } else if let Some(group) = self.group.take() {
            processgroup::kill_the_rest(group).await;
        }
    }

    fn kill(&mut self) {
        // While the child is not reaped it keeps its pid, so that the signal
        // cannot stray. After that the group is seen to with more care.
        if self.child.id().is_some() {
            if let Some(group) = self.group {
                let _ = processgroup::signal(group, GroupSignal::Kill);
            }
            let _ = self.child.start_kill();
        }
    }
}

impl Drop for Family {
    /// For a runtime that ends before the child does.
    fn drop(&mut self) {
        self.kill();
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
        let failed = |error: io::Error| TransportError::Connect {
            target: program.clone(),
            source: error.into(),
        };
        let command = Command::new(program)
            .args(args)
            .env_clear()
            .envs(child_environment(std::env::vars_os(), Additions::default()))
            .kill_on_drop(true);
        let (pty, far_end, child) = {
            // No other child may inherit this terminal: see `FORK`.
            let _guard = lock(&FORK);
            let (pty, pts) = pty_process::open().map_err(io_error).map_err(failed)?;
            pty.resize(Size::new(options.rows, options.cols))
                .map_err(io_error)
                .map_err(failed)?;
            let far_end = FarEnd::of(&pts).map_err(failed)?;
            let child = command.spawn(pts).map_err(io_error).map_err(failed)?;
            (pty, far_end, child)
        };
        #[cfg(test)]
        let pid = child.id();
        let (stop, stopping) = oneshot::channel();
        let supervisor = tokio::spawn(Family::new(child).supervise(far_end, stopping));
        let (reader, writer) = pty.into_split();
        Ok(Live {
            reader: tokio::sync::Mutex::new(Some(reader)),
            writer: tokio::sync::Mutex::new(Some(writer)),
            write_timeout: options.write_timeout,
            stop: Mutex::new(Some((stop, supervisor))),
            #[cfg(test)]
            pid,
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
        // On macOS a child whose output nobody has read is only gone once its
        // terminal is closed.
        *ending.reader.lock().await = None;
        *ending.writer.lock().await = None;
        let stop = lock(&ending.stop).take();
        if let Some((stop, supervisor)) = stop {
            drop(stop);
            let _ = supervisor.await;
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
                match live.writer.lock().await.as_mut() {
                    Some(writer) => writer.write_all(data).await,
                    None => Err(io::ErrorKind::BrokenPipe.into()),
                }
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
            let reading = async {
                match live.reader.lock().await.as_mut() {
                    Some(reader) => reader.read(&mut data).await,
                    None => Ok(0),
                }
            };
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
        self.live().ok()?.pid
    }
}
