// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is between parentheses.

use std::sync::LazyLock;

use regex::Regex;

use super::parse::{length, quoted, Mistake, Parser, Read, Token};
use super::part::{Flags, Part, Parts, Width};

const UNEXPECTED_END: &str = "unexpected end of pattern";
/// More than the number of any group.
const MAX_GROUPS: usize = 1_073_741_823;

/// What flags are read for.
enum FlagsFor {
    ThePattern,
    AGroup { add: Flags, remove: Flags },
}

/// As Python's `str.isidentifier`.
fn is_identifier(name: &str) -> bool {
    static IDENTIFIER: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^[\p{XID_Start}_]\p{XID_Continue}*$").ok());
    IDENTIFIER.as_ref().is_some_and(|one| one.is_match(name))
}

impl Parser {
    /// Reads what is behind an opening parenthesis, which may be no part.
    pub(super) fn group(
        &mut self,
        verbose: &mut bool,
        nested: u32,
        first: bool,
    ) -> Read<Option<Part>> {
        let begin = self.position() - 1;
        let (mut add, mut remove) = (Flags::NONE, Flags::NONE);
        let mut name = None;
        if self.takes('?')? {
            let this = self.get_some(UNEXPECTED_END)?;
            match this.character {
                _ if this.escaped => return Err(self.unknown("", this)),
                'P' => {
                    if self.takes('<')? {
                        let given = self.get_until('>', "group name")?;
                        self.check_name(&given)?;
                        name = Some(given);
                    } else if self.takes('=')? {
                        let given = self.get_until(')', "group name")?;
                        let number = self.named(&given)?;
                        return self.refer_to(number, length(&given) + 1).map(Some);
                    } else {
                        let that = self.get_some(UNEXPECTED_END)?;
                        return Err(self.unknown("P", that));
                    }
                }
                ':' => {}
                '#' => return self.comment(begin).map(|()| None),
                '=' | '!' | '<' => {
                    return self.look(this.character, *verbose, nested, begin).map(Some);
                }
                '(' => return self.conditional(*verbose, nested, begin).map(Some),
                '>' => {
                    let parts = self.ways(*verbose, nested + 1)?;
                    self.close(begin)?;
                    return Ok(Some(Part::Atomic(parts)));
                }
                '-' | 'L' | 'i' | 'm' | 's' | 'x' | 'a' | 'u' => match self.flags(this)? {
                    FlagsFor::AGroup {
                        add: on,
                        remove: off,
                    } => (add, remove) = (on, off),
                    FlagsFor::ThePattern if first => {
                        *verbose = self.flags.has(Flags::VERBOSE);
                        return Ok(None);
                    }
                    FlagsFor::ThePattern => {
                        let why = "global flags not at the start of the expression";
                        return Err(self.wrong_at(why, begin));
                    }
                },
                _ => return Err(self.unknown("", this)),
            }
            if name.is_none() {
                let verbose = (*verbose || add.has(Flags::VERBOSE)) && !remove.has(Flags::VERBOSE);
                let parts = self.ways(verbose, nested + 1)?;
                self.close(begin)?;
                return Ok(Some(Part::Group {
                    number: None,
                    add,
                    remove,
                    parts,
                }));
            }
        }
        let number = self.open_group(name)?;
        let parts = self.ways(*verbose, nested + 1)?;
        self.close(begin)?;
        let width = Width::of(&parts, &self.groups);
        if let Some(group) = self.groups.get_mut(number) {
            *group = Some(width);
        }
        Ok(Some(Part::Group {
            number: Some(number),
            add,
            remove,
            parts,
        }))
    }

    fn unknown(&self, after: &str, this: Token) -> Mistake {
        let why = format!("unknown extension ?{after}{}", this.text());
        self.wrong(&why, after.len() + this.length() + 1)
    }

    fn comment(&mut self, begin: usize) -> Read<()> {
        while !self.takes(')')? {
            if self.next.is_none() {
                return Err(self.wrong_at("missing ), unterminated comment", begin));
            }
            self.advance()?;
        }
        Ok(())
    }

    fn close(&mut self, begin: usize) -> Read<()> {
        if self.takes(')')? {
            Ok(())
        } else {
            Err(self.wrong_at("missing ), unterminated subpattern", begin))
        }
    }

    fn open_group(&mut self, name: Option<String>) -> Read<usize> {
        let number = self.groups.len();
        self.groups.push(None);
        if let Some(name) = name {
            if let Some(before) = self.names.get(&name) {
                let why = format!(
                    "redefinition of group name '{name}' as group {number}; was group {before}"
                );
                return Err(self.wrong(&why, length(&name) + 1));
            }
            self.names.insert(name, number);
        }
        Ok(number)
    }

    fn check_name(&self, name: &str) -> Read<()> {
        if is_identifier(name) {
            return Ok(());
        }
        let why = format!("bad character in group name {}", quoted(name));
        Err(self.wrong(&why, length(name) + 1))
    }

    /// The number of the group with a name.
    fn named(&self, name: &str) -> Read<usize> {
        self.check_name(name)?;
        let unknown = || self.wrong(&format!("unknown group name '{name}'"), length(name) + 1);
        self.names.get(name).copied().ok_or_else(unknown)
    }

    /// What a group matched, which the text `back` characters before asks for.
    pub(super) fn refer_to(&self, number: usize, back: usize) -> Read<Part> {
        if self.groups.get(number).copied().flatten().is_none() {
            return Err(self.wrong("cannot refer to an open group", back));
        }
        self.check_behind(number)?;
        Ok(Part::Reference(number))
    }

    /// Refuses to look behind for a group that is not there yet.
    fn check_behind(&self, number: usize) -> Read<()> {
        let Some(behind) = self.behind else {
            return Ok(());
        };
        if self.groups.get(number).copied().flatten().is_none() {
            return Err(self.wrong("cannot refer to an open group", 0));
        }
        if number >= behind {
            let why = "cannot refer to group defined in the same lookbehind subpattern";
            return Err(self.wrong(why, 0));
        }
        Ok(())
    }

    /// Reads what has to be there, or not, ahead or behind.
    fn look(&mut self, this: char, verbose: bool, nested: u32, begin: usize) -> Read<Part> {
        let before = self.behind;
        let behind = this == '<';
        let mut not = this == '!';
        if behind {
            let that = self.get_some(UNEXPECTED_END)?;
            if !that.is('=') && !that.is('!') {
                return Err(self.unknown("<", that));
            }
            not = that.is('!');
            self.behind = before.or(Some(self.groups.len()));
        }
        let parts = self.ways(verbose, nested + 1)?;
        self.behind = before;
        self.close(begin)?;
        if not && parts.is_empty() {
            return Ok(Part::Failure);
        }
        Ok(Part::Look { behind, parts })
    }

    /// Reads one of two ways, by whether a group has matched.
    fn conditional(&mut self, verbose: bool, nested: u32, begin: usize) -> Read<Part> {
        let name = self.get_until(')', "group name")?;
        let number = if name.bytes().all(|one| one.is_ascii_digit()) {
            let number = name.parse().unwrap_or(MAX_GROUPS);
            if number >= MAX_GROUPS {
                let why = format!("invalid group reference {}", name.trim_start_matches('0'));
                return Err(self.wrong(&why, name.len() + 1));
            }
            if number == 0 {
                return Err(self.wrong("bad group number", name.len() + 1));
            }
            let position = self.position().saturating_sub(name.len() + 1);
            self.asked_for.push((number, position));
            number
        } else {
            self.named(&name)?
        };
        self.check_behind(number)?;
        let mut ways = [self.sequence(verbose, nested + 1, false)?, Parts::new()];
        if self.takes('|')? {
            let [_, other] = &mut ways;
            *other = self.sequence(verbose, nested + 1, false)?;
            if self.next.is_some_and(|next| next.is('|')) {
                return Err(self.wrong("conditional backref with more than two branches", 0));
            }
        }
        self.close(begin)?;
        Ok(Part::Conditional { number, ways })
    }

    /// Reads flags, for a group or for all of the pattern.
    fn flags(&mut self, mut this: Token) -> Read<FlagsFor> {
        const MISSING: &str = "missing -, : or )";
        const NO_LOCALE: &str = "bad inline flags: cannot use 'L' flag with a str pattern";
        const TWO_KINDS: &str = "bad inline flags: flags 'a', 'u' and 'L' are incompatible";
        const KIND_OFF: &str = "bad inline flags: cannot turn off flags 'a', 'u' and 'L'";
        let kinds = Flags::ASCII | Flags::UNICODE;
        let (mut add, mut remove) = (Flags::NONE, Flags::NONE);
        while !this.is('-') {
            if this.is('L') {
                return Err(self.wrong(NO_LOCALE, 0));
            }
            let one = self.flag(this, MISSING)?;
            add |= one;
            if one.has(kinds) && add & kinds != one {
                return Err(self.wrong(TWO_KINDS, 0));
            }
            this = self.get_some(MISSING)?;
            if this.is(')') {
                self.flags |= add;
                return Ok(FlagsFor::ThePattern);
            }
            if this.is(':') {
                return Ok(FlagsFor::AGroup { add, remove });
            }
        }
        this = self.get_some("missing flag")?;
        let mut missing = "missing flag";
        loop {
            if this.is('L') {
                return Err(self.wrong(KIND_OFF, 0));
            }
            let one = self.flag(this, missing)?;
            if one.has(kinds) {
                return Err(self.wrong(KIND_OFF, 0));
            }
            remove |= one;
            missing = "missing :";
            this = self.get_some(missing)?;
            if this.is(':') {
                break;
            }
        }
        if add.has(remove) {
            return Err(self.wrong("bad inline flags: flag turned on and off", 1));
        }
        Ok(FlagsFor::AGroup { add, remove })
    }

    fn flag(&self, this: Token, missing: &str) -> Read<Flags> {
        let known = Flags::of_letter(this.character).filter(|_| !this.escaped);
        known.ok_or_else(|| {
            let letter = !this.escaped && this.character.is_alphabetic();
            let why = if letter { "unknown flag" } else { missing };
            self.wrong(why, this.length())
        })
    }
}
