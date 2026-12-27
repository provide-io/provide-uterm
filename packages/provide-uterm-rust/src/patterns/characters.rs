// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a part of a pattern may match that stands for one character.

use std::ops::{BitAnd, BitOr, Not};
use std::sync::LazyLock;

use regex::Regex;

use super::part::{Category, Flags, Item, Kind, Part};

/// A set of characters, with one bit for each ASCII character, and one for each
/// kind of others: digits, the rest of `\w`, white space, and what is left.
/// Three more are for the letters that are an i, a k and an s without regard to
/// case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Characters {
    ascii: u128,
    kinds: u8,
}

const DIGITS: u8 = 1;
const LETTERS: u8 = 1 << 1;
const SPACES: u8 = 1 << 2;
const OTHERS: u8 = 1 << 3;
/// The letters beyond ASCII that are one of two without regard to case.
const SAME_LETTERS: [(&str, [u32; 2], u8); 3] = [
    ("iI", [0x130, 0x131], 1 << 4),
    ("kK", [0x212a, 0x212a], 1 << 5),
    ("sS", [0x17f, 0x17f], 1 << 6),
];
const LIKE_ASCII: u8 = 0b111 << 4;
const KINDS: u8 = 0b111_1111;

const fn bits(text: &str) -> u128 {
    let mut remaining = text.as_bytes();
    let mut set = 0;
    while let Some((&one, rest)) = remaining.split_first() {
        set |= 1 << one;
        remaining = rest;
    }
    set
}

const UPPER: u128 = bits("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
/// White space, but not to a pattern for ASCII.
const RARE_SPACES: u128 = bits("\x1c\x1d\x1e\x1f");

impl Characters {
    pub(super) const NONE: Self = Self { ascii: 0, kinds: 0 };
    pub(super) const EVERY: Self = Self {
        ascii: u128::MAX,
        kinds: KINDS,
    };
    pub(super) const NEW_LINE: Self = Self {
        ascii: bits("\n"),
        kinds: 0,
    };

    pub(super) fn meets(self, other: Self) -> bool {
        self & other != Self::NONE
    }

    /// All that `part`, which stands for one character, may match, and maybe
    /// some more.
    pub(super) fn of(part: &Part, flags: Flags) -> Self {
        match part {
            Part::Any if flags.has(Flags::DOT_ALL) => Self::EVERY,
            Part::Any => !Self::NEW_LINE,
            Part::Literal(one) => Self::among(false, &[Item::Range(*one, *one)], flags),
            Part::NotLiteral(one) => Self::among(true, &[Item::Range(*one, *one)], flags),
            Part::In { not, items } => Self::among(*not, items, flags),
            _ => Self::EVERY,
        }
    }

    fn among(not: bool, items: &[Item], flags: Flags) -> Self {
        let (mut may, mut surely) = (Self::NONE, Self::NONE);
        for item in items {
            match *item {
                Item::Category(category) => {
                    let matched = Self::in_category(category, flags);
                    (may, surely) = (may | matched, surely | matched);
                }
                Item::Range(first, last) => {
                    let (exactly, beyond) = Self::between(first, last);
                    surely = surely | exactly;
                    let all = exactly | beyond;
                    may = may
                        | if flags.has(Flags::IGNORE_CASE) {
                            all.in_any_case()
                        } else {
                            all
                        };
                }
            }
        }
        if not {
            !surely
        } else {
            may
        }
    }

    fn in_category(category: Category, flags: Flags) -> Self {
        let digits = bits("0123456789");
        let mut matched = match category.kind {
            Kind::Digit => Self {
                ascii: digits,
                kinds: DIGITS,
            },
            Kind::Space => Self {
                ascii: bits(" \t\n\r\x0b\x0c") | RARE_SPACES,
                kinds: SPACES,
            },
            Kind::Word => Self {
                ascii: digits | bits("_") | UPPER | UPPER << 32,
                kinds: DIGITS | LETTERS | LIKE_ASCII,
            },
        };
        if flags.has(Flags::ASCII) {
            matched = Self {
                ascii: matched.ascii & !RARE_SPACES,
                kinds: 0,
            };
        }
        if category.not {
            !matched
        } else {
            matched
        }
    }

    /// The ASCII characters of a range, and which kinds of others it may have.
    fn between(first: u32, last: u32) -> (Self, Self) {
        let ascii = (first..=last.min(127)).fold(0, |set, one| set | 1 << one);
        let exactly = Self { ascii, kinds: 0 };
        let kinds = match (first, last) {
            (_, 0..=127) => 0,
            _ if first < last => KINDS,
            _ => kind_of(first),
        };
        (exactly, Self { ascii: 0, kinds })
    }

    fn in_any_case(mut self) -> Self {
        self.ascii |= (self.ascii & UPPER) << 32 | self.ascii >> 32 & UPPER;
        for (letters, _, kind) in SAME_LETTERS {
            let all = Self {
                ascii: bits(letters),
                kinds: kind,
            };
            if self.meets(all) {
                self = self | all;
            }
        }
        // One letter, the iota, is also a mark below others, which is no letter.
        if self.kinds & (LETTERS | OTHERS) != 0 {
            self.kinds |= LETTERS | OTHERS;
        }
        self
    }
}

/// Of a character beyond ASCII.
fn kind_of(character: u32) -> u8 {
    static KINDS: LazyLock<Option<(Regex, Regex)>> = LazyLock::new(|| {
        let digit = Regex::new(r"^\p{Nd}$").ok()?;
        Some((digit, Regex::new(r"^[\p{L}\p{N}]$").ok()?))
    });
    for (_, alike, kind) in SAME_LETTERS {
        if alike.contains(&character) {
            return kind;
        }
    }
    let (Some((digit, letter)), Some(character)) = (&*KINDS, char::from_u32(character)) else {
        return OTHERS;
    };
    let text = character.encode_utf8(&mut [0; 4]).to_owned();
    if digit.is_match(&text) {
        DIGITS
    } else if letter.is_match(&text) {
        LETTERS
    } else if character.is_whitespace() {
        SPACES
    } else {
        OTHERS
    }
}

impl BitOr for Characters {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self {
            ascii: self.ascii | other.ascii,
            kinds: self.kinds | other.kinds,
        }
    }
}

impl BitAnd for Characters {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        Self {
            ascii: self.ascii & other.ascii,
            kinds: self.kinds & other.kinds,
        }
    }
}

impl Not for Characters {
    type Output = Self;

    fn not(self) -> Self {
        Self {
            ascii: !self.ascii,
            kinds: !self.kinds & KINDS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Category, Characters, Flags, Item, Kind, Part};

    fn literal(ch: char, flags: Flags) -> Characters {
        Characters::of(&Part::Literal(u32::from(ch)), flags)
    }

    #[test]
    fn categories_partition_ascii_and_unicode() {
        let mut covered = Characters::NONE;
        for ch in ('\0'..='\x7f').chain(['٣', 'É', '\u{2003}', '🎲', 'İ', '\u{212a}', 'ſ']) {
            let one = literal(ch, Flags::NONE);
            assert!(one.meets(one), "{ch:?}");
            assert!(!covered.meets(one), "{ch:?}");
            covered = covered | one;
            let digit = ch.is_ascii_digit() || ch == '٣';
            let space = ch.is_whitespace() || ('\x1c'..='\x1f').contains(&ch);
            let word = ch.is_alphanumeric() || ch == '_';
            for (kind, matched) in [
                (Kind::Digit, digit),
                (Kind::Space, space),
                (Kind::Word, word),
            ] {
                for not in [false, true] {
                    let category = Category { kind, not };
                    let normal = Characters::in_category(category, Flags::NONE);
                    let ascii = Characters::in_category(category, Flags::ASCII);
                    let in_ascii = ch.is_ascii() && matched && !('\x1c'..='\x1f').contains(&ch);
                    assert_eq!(normal.meets(one), matched != not, "{ch:?} {category:?}");
                    assert_eq!(ascii.meets(one), in_ascii != not, "{ch:?} {category:?}");
                }
            }
        }
        assert_eq!(covered, Characters::EVERY);
    }

    #[test]
    fn ignore_case_includes_unicode_peers_of_ascii_letters() {
        for group in ["iIİı", "kK\u{212a}", "sSſ", "aA", "zZ"] {
            let expected = group
                .chars()
                .fold(Characters::NONE, |set, ch| set | literal(ch, Flags::NONE));
            for ch in group.chars() {
                assert_eq!(literal(ch, Flags::IGNORE_CASE), expected, "{ch:?}");
            }
        }
    }

    #[test]
    fn negating_mixed_categories_excludes_every_member() {
        let category = |kind| Item::Category(Category { kind, not: false });
        let items = [category(Kind::Space), category(Kind::Digit)];
        let others = Characters::among(true, &items, Flags::NONE);
        for ch in ['0', '٣', ' ', '\u{2003}'] {
            assert!(!others.meets(literal(ch, Flags::NONE)));
        }
        assert!(others.meets(literal('a', Flags::NONE)));
    }

    #[test]
    fn unicode_ranges_include_categories_between_the_endpoints() {
        let items = [Item::Range(0x80, 0x3000)];
        let range = Characters::among(false, &items, Flags::NONE);
        for ch in ['É', '٣', '\u{2003}', 'ſ', '\u{345}'] {
            assert!(range.meets(literal(ch, Flags::NONE)), "{ch:?}");
        }
        assert!(!range.meets(literal('B', Flags::NONE)));
    }

    #[test]
    fn folding_a_letter_or_a_combining_mark_allows_its_counterpart() {
        let iota = literal('Ι', Flags::NONE);
        let mark = literal('\u{345}', Flags::NONE);
        let both = iota | mark;
        for set in [iota, mark, both] {
            assert_eq!(set.in_any_case(), both);
        }
        let digit = literal('٣', Flags::NONE);
        assert_eq!((iota | digit).in_any_case(), both | digit);
        assert_eq!(digit.in_any_case(), digit);
    }
}
