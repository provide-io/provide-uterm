// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `provide.uterm.expect`: send keys and wait for output.

use std::time::Duration;

use tokio::time::Instant;

use super::{ExpectSession, SessionError, MAX_SEND_BYTES, MAX_TIMEOUT};
use crate::redaction::PyPattern;
use crate::sanitizer::{prepare_keystrokes, DEFAULT_MAX_BYTES};

/// Default total wait of [`send_and_expect`].
pub const DEFAULT_EXPECT_TIMEOUT: Duration = Duration::from_secs(5);

const MAX_PATTERN_BYTES: usize = 4096;
const MIN_WAIT: Duration = Duration::from_millis(1);

/// The outcome of [`send_and_expect`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpectResult {
    /// The matched text, when an expectation was met.
    pub matched_text: Option<String>,
    /// The last screen looked at.
    pub screen: String,
    /// The wait ran out first.
    pub timed_out: bool,
}

impl ExpectResult {
    /// Whether an expectation was met.
    #[must_use]
    pub fn matched(&self) -> bool {
        self.matched_text.is_some()
    }
}

/// Configuration of [`send_and_expect`].
#[derive(Debug, Clone)]
pub struct ExpectOptions {
    /// Match by substring.
    pub expect_text: Option<String>,
    /// Match by Python-dialect regular expression.
    pub expect_regex: Option<String>,
    /// Total wait; `None` selects [`DEFAULT_EXPECT_TIMEOUT`].
    pub timeout: Option<Duration>,
    /// Run the keys through [`prepare_keystrokes`].
    pub sanitize: bool,
}

impl Default for ExpectOptions {
    fn default() -> Self {
        Self {
            expect_text: None,
            expect_regex: None,
            timeout: None,
            sanitize: true,
        }
    }
}

fn find_match(screen: &str, text: Option<&str>, pattern: Option<&PyPattern>) -> Option<String> {
    match text {
        Some(text) if screen.contains(text) => Some(text.to_owned()),
        _ => pattern?.find(screen).map(str::to_owned),
    }
}

/// Send `keys` and wait until the expected text or pattern is on screen. With
/// no expectation, waits for one screen change.
///
/// # Errors
/// `Pattern` or `InvalidParameter` before anything is sent, or the session's
/// own failure.
pub async fn send_and_expect<S: ExpectSession + ?Sized>(
    session: &S,
    keys: &str,
    options: &ExpectOptions,
) -> Result<ExpectResult, SessionError> {
    let timeout = options.timeout.unwrap_or(DEFAULT_EXPECT_TIMEOUT);
    if timeout > MAX_TIMEOUT {
        return Err(SessionError::InvalidParameter("timeout too long"));
    }
    if keys.len() > MAX_SEND_BYTES {
        return Err(SessionError::InvalidParameter("keys too long"));
    }
    let payload = if options.sanitize {
        prepare_keystrokes(keys, DEFAULT_MAX_BYTES)
    } else {
        keys.to_owned()
    };
    let pattern = match options.expect_regex.as_deref() {
        Some(p) if p.len() > MAX_PATTERN_BYTES => {
            return Err(SessionError::InvalidParameter("expect_regex too long"));
        }
        other => other.map(PyPattern::new).transpose()?,
    };
    let text = options.expect_text.as_deref();

    let mut since = session.screen_change_seq();
    // An empty payload is a pure read/wait: emit no stray frame.
    if !payload.is_empty() {
        session
            .send(&payload)
            .await
            .map_err(SessionError::Session)?;
    }
    let start = Instant::now();
    let done = |matched_text, screen, timed_out| {
        Ok(ExpectResult {
            matched_text,
            screen,
            timed_out,
        })
    };
    let mut screen = session.snapshot().screen;
    if let Some(matched) = find_match(&screen, text, pattern.as_ref()) {
        return done(Some(matched), screen, false);
    }
    if text.is_none() && pattern.is_none() {
        session
            .wait_for_screen_change(timeout.saturating_sub(start.elapsed()), since)
            .await
            .map_err(SessionError::Session)?;
        return done(None, session.snapshot().screen, false);
    }
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return done(None, screen, true);
        }
        let changed = session
            .wait_for_screen_change(remaining.max(MIN_WAIT), since)
            .await
            .map_err(SessionError::Session)?;
        screen = session.snapshot().screen;
        if let Some(matched) = find_match(&screen, text, pattern.as_ref()) {
            return done(Some(matched), screen, false);
        }
        if !changed {
            return done(None, screen, true);
        }
        since = session.screen_change_seq();
    }
}
