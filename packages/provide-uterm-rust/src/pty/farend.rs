// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The child's end of a terminal, kept open by whoever started the child.
//!
//! macOS drops what a program printed 0.6 s after its end, unless it has been
//! read or somebody else has the terminal open. A busy server would lose the
//! output of a short command.

use std::io;
use std::os::fd::{AsFd, OwnedFd};

use rustix::io::retry_on_intr;
use rustix::termios::{tcdrain, tcflush, QueueSelector};

/// A second descriptor for the child's end of a terminal.
pub(crate) struct FarEnd(OwnedFd);

impl FarEnd {
    /// For the end that the child is about to get.
    pub(crate) fn of<Fd: AsFd>(terminal: Fd) -> io::Result<Self> {
        terminal.as_fd().try_clone_to_owned().map(Self)
    }

    /// Waits until all that was printed has been read, or until nobody can
    /// read it any more.
    pub(crate) fn wait_until_read(&self) {
        // An error means that nobody will read it.
        let _ = retry_on_intr(|| tcdrain(&self.0));
    }

    /// Throws away what has been printed and not read. A child that has ended
    /// is only gone, on macOS, once there is no such output.
    pub(crate) fn discard_unread(&self) {
        // An error means that the terminal is closed, and its output with it.
        let _ = tcflush(&self.0, QueueSelector::OFlush);
    }

    /// Closes it once all that was printed has been read, which ends the
    /// reading if nobody else has the terminal open. To be called when the
    /// child has ended. A thread waits, as there is no event for it.
    pub(crate) fn let_go(self) {
        let started = std::thread::Builder::new()
            .name("uterm-pty".into())
            .spawn(move || self.wait_until_read());
        if let Err(err) = started {
            super::warn(&format!("pty output may be cut off at its end: {err}"));
        }
    }
}
