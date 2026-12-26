// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a pattern consists of.

use std::ops::{BitAnd, BitOr, BitOrAssign, Not};

/// The flags a pattern is read with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags(u8);

impl Flags {
    /// None of them.
    pub const NONE: Self = Self(0);
    /// `i`: without regard to case.
    pub const IGNORE_CASE: Self = Self(1);
    /// `m`: `^` and `$` at every line.
    pub const MULTI_LINE: Self = Self(1 << 1);
    pub(super) const DOT_ALL: Self = Self(1 << 2);
    pub(super) const VERBOSE: Self = Self(1 << 3);
    pub(super) const ASCII: Self = Self(1 << 4);
    pub(super) const UNICODE: Self = Self(1 << 5);

    pub(super) fn of_letter(letter: char) -> Option<Self> {
        Some(match letter {
            'i' => Self::IGNORE_CASE,
            'm' => Self::MULTI_LINE,
            's' => Self::DOT_ALL,
            'x' => Self::VERBOSE,
            'a' => Self::ASCII,
            'u' => Self::UNICODE,
            _ => return None,
        })
    }

    pub(super) fn has(self, one: Self) -> bool {
        self.0 & one.0 != 0
    }

    pub(super) fn changed(self, add: Self, remove: Self) -> Self {
        (self | add) & !remove
    }
}

impl BitOr for Flags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Flags {
    fn bitor_assign(&mut self, other: Self) {
        *self = *self | other;
    }
}

impl BitAnd for Flags {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl Not for Flags {
    type Output = Self;

    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// `\d`, `\s`, `\w`; or with `not`, `\D`, `\S`, `\W`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Category {
    pub(super) kind: Kind,
    pub(super) not: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Digit,
    Space,
    Word,
}

/// What a set of characters consists of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    /// The first and the last of them. Python knows half of a surrogate pair as
    /// a character, too.
    Range(u32, u32),
    Category(Category),
}

/// A place in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// `^`
    LineStart,
    /// `$`
    LineEnd,
    /// `\A`
    TextStart,
    /// `\Z`
    TextEnd,
    /// `\b`
    WordEdge,
    /// `\B`
    NoWordEdge,
}

/// A repeat without a limit, and more than any limit may be.
pub(super) const UNLIMITED: u32 = u32::MAX;

pub(super) type Parts = Vec<Part>;

/// One element of a pattern.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Part {
    Literal(u32),
    NotLiteral(u32),
    Any,
    In {
        not: bool,
        items: Vec<Item>,
    },
    At(Place),
    Repeat {
        least: u32,
        /// [`UNLIMITED`] if there is no limit.
        most: u32,
        possessive: bool,
        parts: Parts,
    },
    Group {
        number: Option<usize>,
        add: Flags,
        remove: Flags,
        parts: Parts,
    },
    Branch(Vec<Parts>),
    /// `(?>...)`
    Atomic(Parts),
    Look {
        behind: bool,
        parts: Parts,
    },
    /// `(?!)`
    Failure,
    Reference(usize),
    Conditional {
        number: usize,
        ways: [Parts; 2],
    },
}

impl Part {
    /// Whether it stands for one character.
    pub(super) fn is_single(&self) -> bool {
        matches!(
            self,
            Self::Literal(_) | Self::NotLiteral(_) | Self::Any | Self::In { .. }
        )
    }

    /// Whether the two are equal to Python, to which no two are that hold others.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        let plain = self.is_single() || matches!(self, Self::At(_) | Self::Reference(_));
        (plain || *self == Self::Failure) && self == other
    }

    /// The parts of a group that does nothing but keep them together.
    pub(super) fn kept_together(self) -> Result<Parts, Self> {
        match self {
            Self::Group {
                number: None,
                add: Flags::NONE,
                remove: Flags::NONE,
                parts,
            } => Ok(parts),
            other => Err(other),
        }
    }
}

/// How many characters something matches, at least and at most.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Width {
    pub(super) low: f64,
    pub(super) high: f64,
}

/// More than any width that matters.
const MAX_WIDTH: f64 = 18_446_744_073_709_552_000.0;

impl Width {
    const NOTHING: Self = Self {
        low: 0.0,
        high: 0.0,
    };

    /// The width of `parts`. `groups` are those of the groups before.
    pub(super) fn of(parts: &[Part], groups: &[Option<Self>]) -> Self {
        let widths = parts.iter().map(|part| Self::of_one(part, groups));
        widths.fold(Self::NOTHING, |all, one| Self {
            low: (all.low + one.low).min(MAX_WIDTH),
            high: (all.high + one.high).min(MAX_WIDTH),
        })
    }

    fn of_one(part: &Part, groups: &[Option<Self>]) -> Self {
        let either = |ways: &[Parts]| {
            let widths = ways.iter().map(|way| Self::of(way, groups));
            let widest = |a: Self, b: Self| Self {
                low: a.low.min(b.low),
                high: a.high.max(b.high),
            };
            widths.reduce(widest).unwrap_or(Self::NOTHING)
        };
        match part {
            Part::Literal(_) | Part::NotLiteral(_) | Part::Any | Part::In { .. } => Self {
                low: 1.0,
                high: 1.0,
            },
            Part::Reference(number) => {
                let width = groups.get(*number).copied().flatten();
                width.unwrap_or(Self::NOTHING)
            }
            Part::Group { parts, .. } | Part::Atomic(parts) => Self::of(parts, groups),
            Part::Repeat {
                least, most, parts, ..
            } => {
                let one = Self::of(parts, groups);
                Self {
                    low: one.low * f64::from(*least),
                    high: one.high * f64::from(*most),
                }
            }
            Part::Branch(ways) => either(ways),
            Part::Conditional { ways, .. } => either(ways),
            Part::At(_) | Part::Look { .. } | Part::Failure => Self::NOTHING,
        }
    }
}
