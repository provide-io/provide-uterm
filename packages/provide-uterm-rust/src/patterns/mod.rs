// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The patterns that callers give: to choose events by, or to wait for on a
//! screen.
//!
//! One is taken only if a search for it cannot take long in an engine that
//! tries one way after the other. The engine here is not such a one, but a
//! pattern that one server takes, the next one takes too.

mod characters;
mod count;
mod group;
mod parse;
mod part;
mod spell;
#[cfg(test)]
mod tests;

use regex::{Regex, RegexBuilder};

use self::parse::{Mistake, Pattern};
pub use self::part::Flags;

/// The longest text that a pattern is searched for in, in characters.
pub const MAX_SEARCHED_CHARS: usize = 8192;
/// Compiled-size cap, so counted repetitions cannot balloon memory.
const REGEX_SIZE_LIMIT: usize = 1 << 21;

/// More than the longest pattern can be nested.
const NEST_LIMIT: u32 = 1000;

/// Why a pattern was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    /// Longer than it may be.
    #[error("longer than {0} characters")]
    TooLong(usize),
    /// It is in order.
    #[error("may take too long")]
    Costly,
    /// It is not in order, or not for the engine here. What is wrong with it is
    /// not part of the text.
    #[error("not a valid regex")]
    Invalid(String),
    /// `(?a)` and `(?u)` for all of it.
    #[error("ASCII and UNICODE flags are incompatible")]
    TwoKinds,
}

impl From<Mistake> for PatternError {
    fn from(mistake: Mistake) -> Self {
        match mistake {
            Mistake::Syntax(why) => Self::Invalid(why),
            Mistake::TwoKinds => Self::TwoKinds,
        }
    }
}

/// Compiles a pattern that cannot take long and is no longer than `max_length`.
///
/// Deviation: the engine has no look ahead or behind, no references, no
/// conditions and nothing that gives nothing back (`a++`, `(?>a+)`), so a
/// pattern with one of them is not in order here.
///
/// # Errors
/// [`PatternError`] says what is wrong with any other.
pub fn compile(pattern: &str, max_length: usize, flags: Flags) -> Result<Regex, PatternError> {
    if pattern.chars().nth(max_length).is_some() {
        return Err(PatternError::TooLong(max_length));
    }
    let read = Pattern::read(pattern, flags)?;
    count::check(&read.parts, &read.groups, read.flags).map_err(|_| PatternError::Costly)?;
    let spelled = spell::spell(&read.parts, read.flags).map_err(|_| {
        let why = "no look-around, reference, condition or possessive repeat is known here";
        PatternError::Invalid(why.to_owned())
    })?;
    RegexBuilder::new(&spelled)
        .size_limit(REGEX_SIZE_LIMIT)
        .nest_limit(NEST_LIMIT)
        .build()
        .map_err(|_| PatternError::Invalid("too big".to_owned()))
}

/// Whether `pattern` is found in the last part of `screen`, where a prompt is.
#[must_use]
pub fn is_at_the_end_of(pattern: &Regex, screen: &str) -> bool {
    let from_behind = screen.char_indices().rev();
    let begin = from_behind.take(MAX_SEARCHED_CHARS).last();
    // The engine knows what is before the part, so that no line begins with it.
    pattern.is_match_at(screen, begin.map_or(0, |(at, _)| at))
}
