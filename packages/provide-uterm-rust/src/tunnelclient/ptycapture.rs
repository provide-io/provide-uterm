// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two ends a terminal share can pump: a child in a new PTY, or the local
//! TTY in raw mode. Port of `provide.uterm.tunnel.pty_capture`.
//!
//! Spawning uses `portable-pty`: giving a child a controlling terminal needs
//! `setsid` and `TIOCSCTTY` between fork and exec, which `nix`, `rustix` and
//! `std` only expose through `unsafe`.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::Duration;

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use rustix::fs::OFlags;
use rustix::process::{kill_process, waitid, Pid, Signal, WaitId, WaitIdOptions};
use rustix::termios::{self, OptionalActions, Termios};

use crate::pty::FarEnd;

/// Size used when a terminal will not say.
pub const DEFAULT_TERM_SIZE: (u16, u16) = (80, 24);
/// Most arguments a spawned command takes.
const MAX_ARGS: usize = 4096;
/// Between two looks at whether a killed child is gone.
const KILLED_POLL: Duration = Duration::from_millis(10);

/// Errors from PTY capture.
#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    /// The command is empty, too long or holds a NUL byte.
    #[error("invalid command")]
    InvalidCommand,
    /// Stdin is not a terminal.
    #[error("stdin is not a TTY")]
    NotATty,
    /// The PTY could not be opened or the command started.
    #[error("cannot spawn in a pty: {0}")]
    Spawn(String),
    /// An underlying I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A terminal whose output is sent to the tunnel and which takes its input.
pub trait PtySource: Send + Sync {
    /// Yields what goes to the remote. Reads block.
    ///
    /// # Errors
    ///
    /// [`PtyError`] if the terminal is closed.
    fn reader(&self) -> Result<Box<dyn Read + Send>, PtyError>;

    /// Takes what comes from the remote. Writes block.
    ///
    /// # Errors
    ///
    /// [`PtyError`] if the terminal is closed.
    fn writer(&self) -> Result<Box<dyn Write + Send>, PtyError>;

    /// Asks whoever shows something to end. What is shown until then can still
    /// be read, and [`close`](Self::close) follows in any case.
    fn hang_up(&self) {}

    /// Whether it is somebody here who types, and wants to end the sharing by
    /// ending that.
    fn is_typed_here(&self) -> bool {
        false
    }

    /// Releases the terminal. Safe to repeat.
    ///
    /// # Errors
    ///
    /// [`PtyError`] if the terminal cannot be restored.
    fn close(&self) -> Result<(), PtyError>;
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type SharedWriter = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

/// Writes to the PTY while the [`SpawnedPty`] keeps ownership of the handle:
/// dropping it types end-of-file, which must not happen to a live child.
struct PtyWriter(SharedWriter);

impl Write for PtyWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        lock(&self.0)
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?
            .write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.0).as_mut().map_or(Ok(()), Write::flush)
    }
}

struct Process {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    /// There until the child is gone and its output read.
    far_end: Weak<FarEnd>,
}

/// A child process running in a new PTY.
pub struct SpawnedPty {
    exit: Mutex<Option<u32>>,
    process: Mutex<Option<Process>>,
    writer: SharedWriter,
    program: String,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The child's end of the terminal, which `portable-pty` does not hand out.
fn far_end(master: &dyn MasterPty) -> io::Result<FarEnd> {
    let name = master.tty_name().ok_or(io::ErrorKind::NotFound)?;
    let no_controlling_terminal = OFlags::NOCTTY.bits().try_into().map_err(io::Error::other)?;
    let terminal = File::options()
        .read(true)
        .write(true)
        .custom_flags(no_controlling_terminal)
        .open(name)?;
    FarEnd::of(terminal)
}

/// Lets go of the child's end once the child is gone. Meant for a thread.
///
/// The child is left to be reaped by [`SpawnedPty::close`].
fn let_go_after(child: Option<u32>, far_end: &FarEnd) {
    let child = child.and_then(|pid| i32::try_from(pid).ok());
    if let Some(child) = child.and_then(Pid::from_raw) {
        let ended = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        // An error means that it has been reaped.
        let _ = rustix::io::retry_on_intr(|| waitid(WaitId::Pid(child), ended));
    }
    far_end.wait_until_read();
}

impl SpawnedPty {
    pub(crate) fn exit_code(&self) -> Option<u32> {
        *lock(&self.exit)
    }
    /// Runs `command` in the current directory; an empty command runs
    /// `$SHELL`, or `/bin/sh`.
    ///
    /// # Errors
    ///
    /// [`PtyError`] for an invalid command or one that cannot be started.
    pub fn spawn(command: &[String]) -> Result<Self, PtyError> {
        Self::spawn_at(
            command,
            None,
            &std::collections::BTreeMap::new(),
            DEFAULT_TERM_SIZE,
        )
    }
    pub(crate) fn spawn_at(
        command: &[String],
        cwd: Option<&std::path::Path>,
        env: &std::collections::BTreeMap<String, String>,
        (cols, rows): (u16, u16),
    ) -> Result<Self, PtyError> {
        if command.len() > MAX_ARGS
            || command.iter().any(|a| a.contains('\0'))
            || command.first().is_some_and(String::is_empty)
        {
            return Err(PtyError::InvalidCommand);
        }
        let (program, args) = match command.split_first() {
            Some((program, args)) => (program.clone(), args),
            None => (
                std::env::var("SHELL")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "/bin/sh".to_owned()),
                &[][..],
            ),
        };
        let spawn_error = |e: &dyn std::fmt::Display| PtyError::Spawn(e.to_string());
        let mut builder = CommandBuilder::new(&program);
        builder.args(args);
        // portable-pty would otherwise start in the home directory.
        if let Some(dir) = cwd {
            builder.cwd(dir);
        } else {
            builder.cwd(std::env::current_dir()?);
        }
        for (k, v) in env {
            builder.env(k, v);
        }
        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(|e| spawn_error(&e))?;
        let writer = pair.master.take_writer().map_err(|e| spawn_error(&e))?;
        let far_end = Arc::new(far_end(&*pair.master)?);
        let kept = Arc::downgrade(&far_end);
        let child = pair
            .slave
            .spawn_command(builder)
            .map_err(|e| spawn_error(&e))?;
        let pid = child.process_id();
        std::thread::Builder::new()
            .name("uterm-pty".to_owned())
            .spawn(move || let_go_after(pid, &far_end))?;
        Ok(Self {
            exit: Mutex::new(None),
            process: Mutex::new(Some(Process {
                master: pair.master,
                child,
                far_end: kept,
            })),
            writer: Arc::new(Mutex::new(Some(writer))),
            program,
        })
    }

    /// The program that was started.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// Whether [`PtySource::close`] has run.
    #[must_use]
    pub fn closed(&self) -> bool {
        lock(&self.process).is_none()
    }

    /// Sets the window size; nothing once closed.
    ///
    /// # Errors
    ///
    /// [`PtyError::Io`] if the terminal refuses it.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PtyError> {
        match lock(&self.process).as_ref() {
            Some(p) => p
                .master
                .resize(size(cols, rows))
                .map_err(|e| PtyError::Io(io::Error::other(e.to_string()))),
            None => Ok(()),
        }
    }

    /// The window size as `(cols, rows)`.
    #[must_use]
    pub fn term_size(&self) -> (u16, u16) {
        lock(&self.process)
            .as_ref()
            .and_then(|p| p.master.get_size().ok())
            .filter(|s| s.cols > 0 && s.rows > 0)
            .map_or(DEFAULT_TERM_SIZE, |s| (s.cols, s.rows))
    }
}

impl PtySource for SpawnedPty {
    fn reader(&self) -> Result<Box<dyn Read + Send>, PtyError> {
        let process = lock(&self.process);
        let process = process.as_ref().ok_or(io::ErrorKind::NotConnected);
        process
            .map_err(io::Error::from)?
            .master
            .try_clone_reader()
            .map_err(|e| PtyError::Io(io::Error::other(e.to_string())))
    }

    fn writer(&self) -> Result<Box<dyn Write + Send>, PtyError> {
        Ok(Box::new(PtyWriter(Arc::clone(&self.writer))))
    }

    fn hang_up(&self) {
        let process = lock(&self.process);
        let child = process.as_ref().and_then(|p| p.child.process_id());
        let child = child.and_then(|pid| i32::try_from(pid).ok());
        if let Some(child) = child.and_then(Pid::from_raw) {
            // It may have ended by itself, and is still there to be reaped.
            let _ = kill_process(child, Signal::HUP);
        }
    }

    /// Kills the child, reaps it and closes the PTY.
    fn close(&self) -> Result<(), PtyError> {
        let Some(mut process) = lock(&self.process).take() else {
            return Ok(());
        };
        let mut status = process.child.try_wait()?;
        if status.is_none() {
            // A child that exited meanwhile cannot be signalled; the loop reaps it.
            let _ = process.child.kill();
            while status.is_none() {
                if let Some(far_end) = process.far_end.upgrade() {
                    far_end.discard_unread();
                }
                std::thread::sleep(KILLED_POLL);
                status = process.child.try_wait()?;
            }
        }
        *lock(&self.exit) = status.map(|s| s.exit_code());
        // Only now, with the child gone, may the writer type its end-of-file.
        // A write still blocked on a grandchild keeps the handle instead.
        match self.writer.try_lock() {
            Ok(mut writer) => *writer = None,
            Err(TryLockError::Poisoned(p)) => *p.into_inner() = None,
            Err(TryLockError::WouldBlock) => {}
        }
        Ok(())
    }
}

impl Drop for SpawnedPty {
    fn drop(&mut self) {
        // Nothing to report to from a destructor.
        let _ = self.close();
    }
}

const CTRL_C: u8 = 0x03;

/// What somebody types at a terminal in raw mode, up to Ctrl+C: that ends it, and
/// nothing after it is read. In raw mode it is a key like any other, which nobody
/// else acts on.
struct Typed {
    input: File,
    ended: bool,
}

impl Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ended {
            return Ok(0);
        }
        let read = self.input.read(buf)?;
        let typed = buf.get(..read).unwrap_or_default();
        let ctrl_c = typed.iter().position(|key| *key == CTRL_C);
        self.ended = ctrl_c.is_some();
        Ok(ctrl_c.unwrap_or(read))
    }
}

/// The local TTY in raw mode: reads are keystrokes, up to Ctrl+C, and writes go
/// to the screen. Dropping it restores the terminal.
#[derive(Debug)]
pub struct TtyProxy {
    input: File,
    output: File,
    saved: Mutex<Option<Termios>>,
}

impl TtyProxy {
    /// A proxy over this process's stdin and stdout.
    ///
    /// # Errors
    ///
    /// [`PtyError::Io`] if the descriptors cannot be duplicated.
    pub fn new() -> Result<Self, PtyError> {
        Ok(Self::with_files(
            io::stdin().as_fd().try_clone_to_owned()?.into(),
            io::stdout().as_fd().try_clone_to_owned()?.into(),
        ))
    }

    /// A proxy over the given handles.
    #[must_use]
    pub fn with_files(input: File, output: File) -> Self {
        Self {
            input,
            output,
            saved: Mutex::new(None),
        }
    }

    /// Whether the TTY is in raw mode.
    #[must_use]
    pub fn active(&self) -> bool {
        lock(&self.saved).is_some()
    }

    /// Enters raw mode and returns the terminal's size.
    ///
    /// # Errors
    ///
    /// [`PtyError::NotATty`] if the input is not a terminal, or
    /// [`PtyError::Io`] if its mode cannot be changed.
    pub fn start(&self) -> Result<(u16, u16), PtyError> {
        if !termios::isatty(&self.input) {
            return Err(PtyError::NotATty);
        }
        let mut saved = lock(&self.saved);
        if saved.is_none() {
            let original = termios::tcgetattr(&self.input).map_err(io::Error::from)?;
            let mut raw = original.clone();
            raw.make_raw();
            termios::tcsetattr(&self.input, OptionalActions::Flush, &raw)
                .map_err(io::Error::from)?;
            *saved = Some(original);
        }
        drop(saved);
        Ok(self.term_size())
    }

    /// The TTY's size as `(cols, rows)`.
    #[must_use]
    pub fn term_size(&self) -> (u16, u16) {
        termios::tcgetwinsize(&self.input)
            .ok()
            .filter(|w| w.ws_col > 0 && w.ws_row > 0)
            .map_or(DEFAULT_TERM_SIZE, |w| (w.ws_col, w.ws_row))
    }
}

impl PtySource for TtyProxy {
    fn reader(&self) -> Result<Box<dyn Read + Send>, PtyError> {
        Ok(Box::new(Typed {
            input: self.input.try_clone()?,
            ended: false,
        }))
    }

    fn writer(&self) -> Result<Box<dyn Write + Send>, PtyError> {
        Ok(Box::new(self.output.try_clone()?))
    }

    fn is_typed_here(&self) -> bool {
        true
    }

    fn close(&self) -> Result<(), PtyError> {
        if let Some(original) = lock(&self.saved).take() {
            termios::tcsetattr(&self.input, OptionalActions::Flush, &original)
                .map_err(io::Error::from)?;
        }
        Ok(())
    }
}

impl Drop for TtyProxy {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
