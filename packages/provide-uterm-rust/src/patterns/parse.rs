// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python's own reading of a pattern (`CPython`'s `re._parser`).
//!
//! What a server refuses depends on it: a pattern that one server takes, the
//! next one takes too.

use std::collections::HashMap;

use super::part::{Category, Flags, Item, Kind, Part, Parts, Place, Width, UNLIMITED};

/// What is wrong with a pattern, in Python's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Mistake {
    Syntax(String),
    /// Python does not count this one as a mistake of the pattern.
    TwoKinds,
}

pub(super) type Read<T> = Result<T, Mistake>;

/// How deep groups may be nested. The engine takes no more either.
const MAX_NESTED: u32 = 250;

const WHITE_SPACE: [char; 6] = [' ', '\t', '\n', '\r', '\x0b', '\x0c'];

/// A character of the pattern, maybe with a backslash before it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Token {
    pub(super) escaped: bool,
    pub(super) character: char,
}

impl Token {
    pub(super) fn is(self, character: char) -> bool {
        self == Self {
            escaped: false,
            character,
        }
    }

    pub(super) fn length(self) -> usize {
        1 + usize::from(self.escaped)
    }

    pub(super) fn text(self) -> String {
        let backslash = self.escaped.then_some('\\');
        backslash.into_iter().chain([self.character]).collect()
    }
}

/// A pattern that was read.
#[derive(Debug)]
pub(super) struct Pattern {
    pub(super) parts: Parts,
    /// Of the whole pattern.
    pub(super) flags: Flags,
    /// The widths of its groups.
    pub(super) groups: Vec<Option<Width>>,
}

/// Reads one pattern.
pub(super) struct Parser {
    text: Vec<char>,
    index: usize,
    /// The one to come, if the pattern is not at its end.
    pub(super) next: Option<Token>,
    pub(super) flags: Flags,
    pub(super) names: HashMap<String, usize>,
    /// The widths of the groups; `None` for one that is still open, and for
    /// the whole pattern.
    pub(super) groups: Vec<Option<Width>>,
    /// How many groups there were where the outermost look behind began.
    pub(super) behind: Option<usize>,
    /// The groups that conditions ask for by number, which may come later, and
    /// where they do.
    pub(super) asked_for: Vec<(usize, usize)>,
}

impl Pattern {
    pub(super) fn read(text: &str, flags: Flags) -> Read<Self> {
        let mut parser = Parser {
            text: text.chars().collect(),
            index: 0,
            next: None,
            flags,
            names: HashMap::new(),
            groups: vec![None],
            behind: None,
            asked_for: Vec::new(),
        };
        parser.advance()?;
        let parts = parser.ways(false, 0)?;
        if parser.flags.has(Flags::ASCII) && parser.flags.has(Flags::UNICODE) {
            return Err(Mistake::TwoKinds);
        }
        if parser.next.is_some() {
            return Err(parser.wrong("unbalanced parenthesis", 0));
        }
        for &(number, position) in &parser.asked_for {
            if number >= parser.groups.len() {
                let why = format!("invalid group reference {number}");
                return Err(parser.wrong_at(&why, position));
            }
        }
        check_looks_behind(&parts, &parser.groups)?;
        Ok(Self {
            parts,
            flags: parser.flags,
            groups: parser.groups,
        })
    }
}

/// Refuses what Python's compiler has against a pattern.
fn check_looks_behind(parts: &[Part], groups: &[Option<Width>]) -> Read<()> {
    for part in parts {
        match part {
            Part::Look { behind, parts } => {
                let width = Width::of(parts, groups);
                if *behind && width.low < width.high {
                    let why = "look-behind requires fixed-width pattern";
                    return Err(Mistake::Syntax(why.to_owned()));
                }
                check_looks_behind(parts, groups)?;
            }
            Part::Group { parts, .. } | Part::Atomic(parts) | Part::Repeat { parts, .. } => {
                check_looks_behind(parts, groups)?;
            }
            Part::Branch(ways) => {
                for way in ways {
                    check_looks_behind(way, groups)?;
                }
            }
            Part::Conditional { ways, .. } => {
                for way in ways {
                    check_looks_behind(way, groups)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

impl Parser {
    pub(super) fn advance(&mut self) -> Read<()> {
        let Some(&character) = self.text.get(self.index) else {
            self.next = None;
            return Ok(());
        };
        self.index += 1;
        let mut next = Token {
            escaped: false,
            character,
        };
        if character == '\\' {
            let Some(&character) = self.text.get(self.index) else {
                return Err(self.wrong_at("bad escape (end of pattern)", self.index - 1));
            };
            self.index += 1;
            next = Token {
                escaped: true,
                character,
            };
        }
        self.next = Some(next);
        Ok(())
    }

    /// Whether `what` is to come, which is then taken.
    pub(super) fn takes(&mut self, what: char) -> Read<bool> {
        let is = self.next.is_some_and(|next| next.is(what));
        if is {
            self.advance()?;
        }
        Ok(is)
    }

    pub(super) fn get(&mut self) -> Read<Option<Token>> {
        let this = self.next;
        self.advance()?;
        Ok(this)
    }

    /// The one to come, where the pattern may not end.
    pub(super) fn get_some(&mut self, without: &str) -> Read<Token> {
        self.get()?.ok_or_else(|| self.wrong(without, 0))
    }

    /// Takes the characters to come that are some of `kind`, at most `limit`.
    fn get_while(&mut self, limit: usize, kind: fn(char) -> bool) -> Read<String> {
        let mut taken = String::new();
        while let Some(next) = self.next.filter(|n| !n.escaped && kind(n.character)) {
            if taken.len() >= limit {
                break;
            }
            taken.push(next.character);
            self.advance()?;
        }
        Ok(taken)
    }

    /// Takes what comes before `end`, which is not to be nothing, and `end`.
    pub(super) fn get_until(&mut self, end: char, what: &str) -> Read<String> {
        let mut taken = String::new();
        while let Some(next) = self.next.filter(|next| !next.is(end)) {
            taken.push_str(&next.text());
            self.advance()?;
        }
        let closed = self.takes(end)?;
        if taken.is_empty() {
            return Err(self.wrong(&format!("missing {what}"), usize::from(closed)));
        }
        if !closed {
            let why = format!("missing {end}, unterminated name");
            return Err(self.wrong(&why, length(&taken)));
        }
        Ok(taken)
    }

    /// Where the character to come is.
    pub(super) fn position(&self) -> usize {
        self.index - self.next.map_or(0, Token::length)
    }

    /// What is wrong `back` characters before the one to come.
    pub(super) fn wrong(&self, why: &str, back: usize) -> Mistake {
        self.wrong_at(why, self.position().saturating_sub(back))
    }

    pub(super) fn wrong_at(&self, why: &str, position: usize) -> Mistake {
        let mut why = format!("{why} at position {position}");
        if self.text.contains(&'\n') {
            let before = self.text.iter().take(position);
            let ends = before.enumerate().filter(|(_, one)| **one == '\n');
            let (line, column) = ends.fold((1, position + 1), |(line, _), (at, _)| {
                (line + 1, position - at)
            });
            why = format!("{why} (line {line}, column {column})");
        }
        Mistake::Syntax(why)
    }

    /// Reads alternatives. What all of them begin with is taken out of them,
    /// and those that are one character each are one set.
    pub(super) fn ways(&mut self, mut verbose: bool, nested: u32) -> Read<Parts> {
        let mut all = Vec::new();
        loop {
            all.push(self.sequence(verbose, nested, nested == 0 && all.is_empty())?);
            if !self.takes('|')? {
                break;
            }
            if nested == 0 {
                verbose = self.flags.has(Flags::VERBOSE);
            }
        }
        if all.len() == 1 {
            return Ok(all.pop().unwrap_or_default());
        }
        let begin = {
            let (first, others) = all
                .split_first()
                .map_or((&[][..], &[][..]), |(f, o)| (f, o));
            let same = |(at, part): &(usize, &Part)| {
                let mut others = others.iter();
                others.all(|way| way.get(*at).is_some_and(|one| one.is_same(part)))
            };
            first.iter().enumerate().take_while(same).count()
        };
        let mut parts = Parts::new();
        for way in &mut all {
            parts = way.drain(..begin).collect();
        }
        parts.push(match one_set(&all) {
            Some(items) => Part::In { not: false, items },
            None => Part::Branch(all),
        });
        Ok(parts)
    }

    /// Reads parts, one after the other. `first` is whether it is the first of
    /// the pattern, where the flags for all of it may be.
    pub(super) fn sequence(&mut self, mut verbose: bool, nested: u32, first: bool) -> Read<Parts> {
        if nested > MAX_NESTED {
            return Err(Mistake::Syntax("nested too deeply".to_owned()));
        }
        let mut parts = Parts::new();
        while let Some(this) = self.next {
            if this.is('|') || this.is(')') {
                break;
            }
            self.advance()?;
            if this.escaped {
                parts.push(self.escape(this.character)?);
                continue;
            }
            match this.character {
                space if verbose && WHITE_SPACE.contains(&space) => {}
                '#' if verbose => while self.get()?.is_some_and(|one| !one.is('\n')) {},
                '[' => parts.push(self.set()?),
                '*' | '+' | '?' | '{' => self.repeat(this.character, &mut parts)?,
                '.' => parts.push(Part::Any),
                '(' => {
                    let first = first && parts.is_empty();
                    parts.extend(self.group(&mut verbose, nested, first)?);
                }
                '^' => parts.push(Part::At(Place::LineStart)),
                '$' => parts.push(Part::At(Place::LineEnd)),
                other => parts.push(Part::Literal(other.into())),
            }
        }
        let mut flat = Parts::with_capacity(parts.len());
        for part in parts {
            match part.kept_together() {
                Ok(parts) => flat.extend(parts),
                Err(part) => flat.push(part),
            }
        }
        Ok(flat)
    }

    /// Reads a set of characters, behind its bracket.
    fn set(&mut self) -> Read<Part> {
        let begin = self.position() - 1;
        let not = self.takes('^')?;
        let mut items = Vec::new();
        loop {
            let this = self.in_set(begin)?;
            if this.is(']') && !items.is_empty() {
                break;
            }
            let low = self.item(this)?;
            if !self.takes('-')? {
                items.push(low);
                continue;
            }
            let that = self.in_set(begin)?;
            if that.is(']') {
                items.extend([low, one('-'.into())]);
                break;
            }
            let high = self.item(that)?;
            match (low, high) {
                (Item::Range(low, _), Item::Range(high, _)) if low <= high => {
                    items.push(Item::Range(low, high));
                }
                _ => {
                    let why = format!("bad character range {}-{}", this.text(), that.text());
                    return Err(self.wrong(&why, this.length() + 1 + that.length()));
                }
            }
        }
        unique(&mut items);
        Ok(match (items.as_slice(), not) {
            ([Item::Range(low, high)], true) if low == high => Part::NotLiteral(*low),
            ([Item::Range(low, high)], false) if low == high => Part::Literal(*low),
            _ => Part::In { not, items },
        })
    }

    fn in_set(&mut self, begin: usize) -> Read<Token> {
        let ended = || self.wrong_at("unterminated character set", begin);
        let this = self.next.ok_or_else(ended)?;
        self.advance()?;
        Ok(this)
    }

    /// Reads how often the last of `parts` is repeated.
    fn repeat(&mut self, this: char, parts: &mut Parts) -> Read<()> {
        let begin = self.position();
        let (least, most) = match this {
            '?' => (0, 1),
            '*' => (0, UNLIMITED),
            '+' => (1, UNLIMITED),
            _ => {
                let Some(times) = self.times(begin)? else {
                    // A brace, and no repeat.
                    self.index = begin;
                    self.advance()?;
                    parts.push(Part::Literal('{'.into()));
                    return Ok(());
                };
                times
            }
        };
        let last = match parts.pop() {
            None | Some(Part::At(_)) => {
                return Err(self.wrong_at("nothing to repeat", begin - 1));
            }
            Some(Part::Repeat { .. }) => {
                return Err(self.wrong_at("multiple repeat", begin - 1));
            }
            Some(last) => last,
        };
        let possessive = !self.takes('?')? && self.takes('+')?;
        parts.push(Part::Repeat {
            least,
            most,
            possessive,
            parts: last.kept_together().unwrap_or_else(|last| vec![last]),
        });
        Ok(())
    }

    /// Reads the counts of a repeat and its closing brace.
    fn times(&mut self, begin: usize) -> Read<Option<(u32, u32)>> {
        if self.next.is_some_and(|next| next.is('}')) {
            return Ok(None);
        }
        let digit = |one: char| one.is_ascii_digit();
        let low = self.get_while(usize::MAX, digit)?;
        let high = if self.takes(',')? {
            self.get_while(usize::MAX, digit)?
        } else {
            low.clone()
        };
        if !self.takes('}')? {
            return Ok(None);
        }
        let count = |text: &str, without| match text.parse::<u32>() {
            _ if text.is_empty() => Ok(without),
            Ok(number) if number < UNLIMITED => Ok(number),
            _ => Err(Mistake::Syntax(
                "the repetition number is too large".to_owned(),
            )),
        };
        let (least, most) = (count(&low, 0)?, count(&high, UNLIMITED)?);
        if most < least {
            return Err(self.wrong_at("min repeat greater than max repeat", begin));
        }
        Ok(Some((least, most)))
    }

    /// Reads what a character in a set is.
    fn item(&mut self, this: Token) -> Read<Item> {
        let kind = this.character;
        if !this.escaped {
            return Ok(one(kind.into()));
        }
        if let Some(category) = category(kind) {
            return Ok(Item::Category(category));
        }
        let value = match control(kind) {
            Some(known) => known,
            None if kind.is_digit(8) => {
                let more = self.get_while(2, |one| one.is_digit(8))?;
                self.octal(&format!("{kind}{more}"))?
            }
            None => self.character(kind)?,
        };
        Ok(one(value))
    }

    /// Reads an escape that is not in a set.
    fn escape(&mut self, kind: char) -> Read<Part> {
        if let Some(category) = category(kind) {
            let items = vec![Item::Category(category)];
            return Ok(Part::In { not: false, items });
        }
        match kind {
            'A' => return Ok(Part::At(Place::TextStart)),
            'Z' => return Ok(Part::At(Place::TextEnd)),
            'b' => return Ok(Part::At(Place::WordEdge)),
            'B' => return Ok(Part::At(Place::NoWordEdge)),
            '0' => {
                let more = self.get_while(2, |one| one.is_digit(8))?;
                return self.octal(&format!("0{more}")).map(Part::Literal);
            }
            _ => {}
        }
        if let Some(known) = control(kind) {
            return Ok(Part::Literal(known));
        }
        if !kind.is_ascii_digit() {
            return self.character(kind).map(Part::Literal);
        }
        let mut number = kind.to_string();
        number.push_str(&self.get_while(1, |one| one.is_ascii_digit())?);
        if number.len() == 2 && number.chars().all(|one| one.is_digit(8)) {
            let third = self.get_while(1, |one| one.is_digit(8))?;
            if !third.is_empty() {
                return self.octal(&(number + &third)).map(Part::Literal);
            }
        }
        let group = number.parse().unwrap_or(usize::MAX);
        if group >= self.groups.len() {
            let why = format!("invalid group reference {number}");
            return Err(self.wrong(&why, number.len()));
        }
        self.refer_to(group, number.len() + 1)
    }

    fn octal(&self, digits: &str) -> Read<u32> {
        let value = u32::from_str_radix(digits, 8).unwrap_or(u32::MAX);
        if value > 0o377 {
            let why = format!("octal escape value \\{digits} outside of range 0-0o377");
            return Err(self.wrong(&why, digits.len() + 1));
        }
        Ok(value)
    }

    /// Reads an escape that stands for one character, wherever it is.
    fn character(&mut self, kind: char) -> Read<u32> {
        let size = match kind {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            'N' => return Err(self.named_character()?),
            letter if letter.is_ascii_alphanumeric() => {
                return Err(self.wrong(&format!("bad escape \\{letter}"), 2));
            }
            other => return Ok(other.into()),
        };
        let digits = self.get_while(size, |one| one.is_ascii_hexdigit())?;
        if digits.len() < size {
            let why = format!("incomplete escape \\{kind}{digits}");
            return Err(self.wrong(&why, digits.len() + 2));
        }
        let value = u32::from_str_radix(&digits, 16).unwrap_or(u32::MAX);
        if value > char::MAX.into() {
            let why = format!("bad escape \\{kind}{digits}");
            return Err(self.wrong(&why, size + 2));
        }
        Ok(value)
    }

    /// No character goes by a name here.
    fn named_character(&mut self) -> Read<Mistake> {
        if !self.takes('{')? {
            return Ok(self.wrong("missing {", 0));
        }
        let name = self.get_until('}', "character name")?;
        let why = format!("undefined character name {}", quoted(&name));
        Ok(self.wrong(&why, length(&name) + r"\N{}".len()))
    }
}

fn one(character: u32) -> Item {
    Item::Range(character, character)
}

pub(super) fn length(text: &str) -> usize {
    text.chars().count()
}

/// As Python shows a text.
pub(super) fn quoted(text: &str) -> String {
    crate::pycompat::repr_value(&text.into())
}

fn category(kind: char) -> Option<Category> {
    let not = kind.is_ascii_uppercase();
    let kind = match kind.to_ascii_lowercase() {
        'd' => Kind::Digit,
        's' => Kind::Space,
        'w' => Kind::Word,
        _ => return None,
    };
    Some(Category { kind, not })
}

/// The characters that have an escape of their own.
fn control(kind: char) -> Option<u32> {
    Some(match kind {
        'a' => 7,
        'b' => 8,
        't' => 9,
        'n' => 10,
        'v' => 11,
        'f' => 12,
        'r' => 13,
        '\\' => 92,
        _ => return None,
    })
}

fn unique(items: &mut Vec<Item>) {
    let mut kept: Vec<Item> = Vec::with_capacity(items.len());
    items.retain(|item| {
        let new = !kept.contains(item);
        if new {
            kept.push(*item);
        }
        new
    });
}

/// The one set that `ways` are, if each is a character or a set.
fn one_set(ways: &[Parts]) -> Option<Vec<Item>> {
    let mut all = Vec::new();
    for way in ways {
        match way.as_slice() {
            [Part::Literal(character)] => all.push(one(*character)),
            [Part::In { not: false, items }] => all.extend(items),
            _ => return None,
        }
    }
    unique(&mut all);
    Some(all)
}
