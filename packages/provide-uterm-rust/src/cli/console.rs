// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a command writes.

use std::fmt;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};

type Stream = Arc<Mutex<Box<dyn Write + Send>>>;

/// The output and error streams of one run. Clones share them.
#[derive(Clone)]
pub struct Console {
    out: Stream,
    err: Stream,
}

impl fmt::Debug for Console {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Console").finish_non_exhaustive()
    }
}

fn write(stream: &Stream, text: &str) -> io::Result<()> {
    // A holder that panicked leaves at worst half a line.
    let mut stream = stream.lock().unwrap_or_else(PoisonError::into_inner);
    stream.write_all(text.as_bytes())?;
    stream.flush()
}

impl Console {
    /// A console over any two writers.
    pub fn new(out: impl Write + Send + 'static, err: impl Write + Send + 'static) -> Self {
        Self {
            out: Arc::new(Mutex::new(Box::new(out))),
            err: Arc::new(Mutex::new(Box::new(err))),
        }
    }

    /// The process's own standard output and error.
    #[must_use]
    pub fn stdio() -> Self {
        Self::new(io::stdout(), io::stderr())
    }

    /// Writes `text` as it is, and flushes.
    ///
    /// # Errors
    ///
    /// When the output is gone or full.
    pub fn out(&self, text: &str) -> io::Result<()> {
        write(&self.out, text)
    }

    /// Writes a line to the output.
    ///
    /// # Errors
    ///
    /// As [`Console::out`].
    pub fn line(&self, text: &str) -> io::Result<()> {
        self.out(&format!("{text}\n"))
    }

    /// Writes `text` to the error stream. There is nowhere to report a failure
    /// to do so.
    pub fn err(&self, text: &str) {
        let _ = write(&self.err, text);
    }
}

/// `text` with control characters as `\u{..}` escapes, for what a server or a
/// peer chose and a terminal is about to show. Direction overrides are escaped
/// too: they reorder what is read.
pub(super) fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let reorders = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if c.is_control() || reorders {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// A URL without its userinfo, query and fragment, any of which can hold a
/// token, and safe to show.
pub(super) fn display_url(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or_default();
    let shown = match base.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest
                .find('/')
                .and_then(|at| rest.split_at_checked(at))
                .unwrap_or((rest, ""));
            let host = authority.rsplit('@').next().unwrap_or_default();
            format!("{scheme}://{host}{path}")
        }
        None => base.to_owned(),
    };
    printable(&shown)
}

#[cfg(test)]
mod tests {
    use super::{display_url, printable, Console};
    use std::io::{self, Write};

    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_closed_output_is_an_error_and_a_closed_error_stream_is_not() {
        let console = Console::new(Closed, Closed);
        assert_eq!(
            console.line("x").expect_err("closed").kind(),
            io::ErrorKind::BrokenPipe
        );
        console.err("x");
        assert_eq!(format!("{console:?}"), "Console { .. }");
    }

    #[test]
    fn nothing_a_terminal_acts_on_is_shown() {
        assert_eq!(
            printable("a\u{1b}[2J\u{9b}é\u{202e}"),
            "a\\u{1b}[2J\\u{9b}é\\u{202e}"
        );
    }

    #[test]
    fn a_url_is_shown_without_what_may_be_a_secret() {
        assert_eq!(display_url("wss://h/ws/term"), "wss://h/ws/term");
        assert_eq!(display_url("wss://u:p@h:1/ws?token=t#f"), "wss://h:1/ws");
        assert_eq!(display_url("wss://h?token=t"), "wss://h");
        assert_eq!(display_url("nonsense\u{7}"), "nonsense\\u{7}");
    }
}
