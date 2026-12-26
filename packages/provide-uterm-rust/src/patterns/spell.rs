// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A pattern as the engine here spells it.

use std::fmt::Write as _;

use super::part::{Flags, Item, Kind, Part, Parts, Place, UNLIMITED};

/// The engine never goes back, so there is much that it does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unknown;

/// What matches no character, and so never.
const NEVER: &str = r"[^\x{0}-\x{10FFFF}]";

/// The pattern for an engine without any flag.
///
/// Deviation: in the middle of a pattern `$` is the end of the text only, and
/// not also the place before a new line at the end.
pub(super) fn spell(parts: &[Part], flags: Flags) -> Result<String, Unknown> {
    let mut out = String::new();
    let ignore_case = flags.has(Flags::IGNORE_CASE);
    out.push_str(if ignore_case { "(?i:" } else { "(?:" });
    sequence(parts, flags, true, &mut out)?;
    out.push(')');
    Ok(out)
}

/// `last` is whether nothing comes after the parts.
fn sequence(parts: &[Part], flags: Flags, last: bool, out: &mut String) -> Result<(), Unknown> {
    let mut parts = parts.iter().peekable();
    while let Some(part) = parts.next() {
        one(part, flags, last && parts.peek().is_none(), out)?;
    }
    Ok(())
}

fn one(part: &Part, flags: Flags, last: bool, out: &mut String) -> Result<(), Unknown> {
    let ascii = flags.has(Flags::ASCII);
    let lines = flags.has(Flags::MULTI_LINE);
    match part {
        Part::Literal(character) => set(false, &[single(*character)], ascii, out),
        Part::NotLiteral(character) => set(true, &[single(*character)], ascii, out),
        Part::In { not, items } => set(*not, items, ascii, out),
        Part::Any if flags.has(Flags::DOT_ALL) => out.push_str("(?s:.)"),
        Part::Any => out.push_str(r"[^\n]"),
        Part::At(place) => out.push_str(match place {
            Place::LineStart if lines => "(?m:^)",
            Place::LineStart | Place::TextStart => r"\A",
            Place::LineEnd if lines => "(?m:$)",
            Place::LineEnd if last => r"\n?\z",
            Place::LineEnd | Place::TextEnd => r"\z",
            Place::WordEdge if ascii => r"(?-u:\b)",
            Place::WordEdge => r"\b",
            Place::NoWordEdge if ascii => return Err(Unknown),
            Place::NoWordEdge => r"\B",
        }),
        Part::Repeat {
            possessive: true, ..
        } => return Err(Unknown),
        Part::Repeat {
            least, most, parts, ..
        } => {
            out.push_str("(?:");
            sequence(parts, flags, false, out)?;
            // Writing to a string never fails.
            let _ = match (*least, *most) {
                (0, UNLIMITED) => write!(out, ")*"),
                (1, UNLIMITED) => write!(out, ")+"),
                (least, UNLIMITED) => write!(out, "){{{least},}}"),
                (least, most) => write!(out, "){{{least},{most}}}"),
            };
        }
        Part::Group {
            add, remove, parts, ..
        } => {
            let within = flags.changed(*add, *remove);
            out.push_str(match within.has(Flags::IGNORE_CASE) {
                same if same == flags.has(Flags::IGNORE_CASE) => "(?:",
                true => "(?i:",
                false => "(?-i:",
            });
            sequence(parts, within, last, out)?;
            out.push(')');
        }
        Part::Branch(ways) => branch(ways, flags, last, out)?,
        Part::Failure => out.push_str(NEVER),
        Part::Atomic(_) | Part::Look { .. } | Part::Reference(_) | Part::Conditional { .. } => {
            return Err(Unknown);
        }
    }
    Ok(())
}

fn branch(ways: &[Parts], flags: Flags, last: bool, out: &mut String) -> Result<(), Unknown> {
    let mut before = "(?:";
    for way in ways {
        out.push_str(before);
        sequence(way, flags, last, out)?;
        before = "|";
    }
    out.push(')');
    Ok(())
}

fn single(character: u32) -> Item {
    Item::Range(character, character)
}

fn set(not: bool, items: &[Item], ascii: bool, out: &mut String) {
    // The engine has a set of no characters only as what is in no other.
    let mut spelled = String::new();
    for item in items {
        match *item {
            Item::Range(first, last) => {
                // No text here has half of a surrogate pair in it.
                let first = char::from_u32(first).unwrap_or('\u{e000}');
                let last = char::from_u32(last).unwrap_or('\u{d7ff}');
                if first <= last {
                    let (first, last) = (u32::from(first), u32::from(last));
                    let _ = write!(spelled, r"\x{{{first:X}}}-\x{{{last:X}}}");
                }
            }
            Item::Category(category) => {
                let within = match (category.kind, ascii) {
                    (Kind::Digit, false) => r"\p{Nd}",
                    (Kind::Digit, true) => "0-9",
                    (Kind::Space, false) => r"\s\x{1C}-\x{1F}",
                    (Kind::Space, true) => r"\t-\r ",
                    (Kind::Word, false) => r"\p{L}\p{N}_",
                    (Kind::Word, true) => "0-9A-Za-z_",
                };
                let not = if category.not { "^" } else { "" };
                let _ = write!(spelled, "[{not}{within}]");
            }
        }
    }
    match (spelled.is_empty(), not) {
        (true, false) => out.push_str(NEVER),
        (true, true) => out.push_str("(?s:.)"),
        (false, _) => {
            let not = if not { "^" } else { "" };
            let _ = write!(out, "[{not}{spelled}]");
        }
    }
}
