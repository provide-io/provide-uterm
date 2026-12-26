// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How long a search for a pattern may take.
//!
//! What is counted are the steps of a search from one place on that fails as
//! late as it can, in an engine that tries one way after the other. Whatever
//! follows a part is tried again for each way in which that part can match:
//! `.*foo.*bar` takes millions of steps. There is one way only where the
//! pattern ends, because the search ends with it (`.*foo.*`), and where what
//! follows cannot match what is repeated (`[^:]*:`).

use super::characters::Characters;
use super::part::{Flags, Part, Parts, Place, Width};

/// How often a part matches, for the count, that is repeated without a limit.
const UNLIMITED: f64 = 1000.0;
/// How many steps a search may take from one place on. It is tried from every
/// place of the text.
const MAX_STEPS: f64 = 12_000.0;
/// What it takes, in steps, to begin with a part that is tried apart from the
/// rest.
const BEGIN: f64 = 2.0;
/// A search that begins at the beginning of a line only may take so many for
/// each character of the line, however long the lines are.
const LINES: [f64; 3] = [10.0, 100.0, 1000.0];

/// It may take too long.
#[derive(Debug, PartialEq)]
pub(super) struct Costly;

/// How often a search gets to a place of the pattern.
#[derive(Clone, Copy)]
struct Arrivals {
    count: f64,
    /// How many of them are at the same place of the text, at most.
    crowd: f64,
    /// What the character before is one of.
    before: Characters,
}

impl Arrivals {
    fn ways(count: f64, crowd: f64) -> Self {
        let before = Characters::EVERY;
        Self {
            count,
            crowd,
            before,
        }
    }
}

/// What comes after a place of the pattern.
#[derive(Clone, Copy)]
struct After {
    /// What the next character has to be one of.
    first: Characters,
    /// How many parts are tried to find out.
    tried: f64,
    /// Nothing of it can fail.
    sure: bool,
}

impl After {
    const THE_END: Self = Self {
        first: Characters::EVERY,
        tried: 1.0,
        sure: true,
    };

    fn all_of(self, parts: &[Part], flags: Flags) -> Self {
        let parts = parts.iter().rev();
        parts.fold(self, |after, part| after.and_before(part, flags))
    }

    /// What comes after a place where `part` is, and then this.
    fn and_before(self, part: &Part, flags: Flags) -> Self {
        let any_of = |ways: &[Self]| Self {
            first: ways
                .iter()
                .fold(Characters::NONE, |all, way| all | way.first),
            tried: ways.iter().map(|way| way.tried).sum(),
            sure: ways.iter().any(|way| way.sure),
        };
        match part {
            one if one.is_single() => Self {
                first: Characters::of(one, flags),
                tried: 1.0,
                sure: false,
            },
            Part::At(_) => Self {
                tried: self.tried + 1.0,
                sure: false,
                ..self
            },
            Part::Group {
                add, remove, parts, ..
            } => self.all_of(parts, flags.changed(*add, *remove)),
            Part::Branch(ways) => {
                let ways: Vec<Self> = ways.iter().map(|way| self.all_of(way, flags)).collect();
                any_of(&ways)
            }
            Part::Repeat {
                least: 0, parts, ..
            } => any_of(&[self.all_of(parts, flags), self]),
            Part::Repeat { parts, .. } | Part::Atomic(parts) => self.all_of(parts, flags),
            _ => Self {
                first: Characters::EVERY,
                tried: self.tried + 1.0,
                sure: false,
            },
        }
    }
}

/// Whether a search for the pattern may take too long. `groups` are the widths
/// of its groups.
pub(super) fn check(parts: &[Part], groups: &[Option<Width>], flags: Flags) -> Result<(), Costly> {
    let steps = |unlimited, max_steps, lines| {
        let mut count = Count {
            groups,
            unlimited,
            max_steps,
            lines,
            again: 0,
        };
        let all = count.sequence(parts, flags, Arrivals::ways(1.0, 1.0), After::THE_END);
        all.map(drop)
    };
    let lines = match parts.first() {
        Some(Part::At(Place::LineStart)) => Some(flags.has(Flags::MULTI_LINE)),
        Some(Part::At(Place::TextStart)) => Some(false),
        _ => None,
    };
    let quick = |lines| {
        let mut lengths = LINES.iter();
        lengths.all(|&length| steps(length, length * MAX_STEPS, lines).is_ok())
    };
    if lines.is_some_and(quick) {
        return Ok(());
    }
    steps(UNLIMITED, MAX_STEPS, false)
}

/// Counts the steps of a pattern, until there are too many.
struct Count<'a> {
    groups: &'a [Option<Width>],
    unlimited: f64,
    max_steps: f64,
    /// Whether each line is searched from its beginning. If a search may go on
    /// in the next lines, all of them could go through the same ones.
    lines: bool,
    again: u32,
}

type Steps = Result<(f64, Arrivals), Costly>;

fn refuse_if(costly: bool) -> Result<(), Costly> {
    if costly {
        Err(Costly)
    } else {
        Ok(())
    }
}

impl Count<'_> {
    /// The steps of the parts, one after the other, and how often the search
    /// gets past them.
    fn sequence(
        &mut self,
        parts: &[Part],
        flags: Flags,
        mut arrivals: Arrivals,
        after: After,
    ) -> Steps {
        let mut followed_by = vec![after];
        let mut next = after;
        for part in parts.iter().rev() {
            next = next.and_before(part, flags);
            followed_by.push(next);
        }
        let mut followed_by = followed_by.into_iter().rev().peekable();
        let mut steps = 0.0;
        for part in parts {
            if followed_by.next().is_some_and(|with_it| with_it.sure) {
                arrivals = Arrivals {
                    before: arrivals.before,
                    ..Arrivals::ways(1.0, 1.0)
                };
            }
            let after = followed_by.peek().copied().unwrap_or(after);
            let (taken, then) = self.part(part, flags, arrivals, after)?;
            steps += arrivals.count.max(taken);
            refuse_if(steps > self.max_steps)?;
            arrivals = then;
        }
        Ok((steps, arrivals))
    }

    fn part(&mut self, part: &Part, flags: Flags, arrivals: Arrivals, after: After) -> Steps {
        let count = arrivals.count;
        match part {
            one if one.is_single() => {
                let before = Characters::of(one, flags);
                refuse_if(self.lines && self.again > 0 && before.meets(Characters::NEW_LINE))?;
                Ok((count, Arrivals { before, ..arrivals }))
            }
            Part::Repeat {
                least,
                most,
                possessive,
                parts,
            } => {
                let least = f64::from(*least);
                let repeat = Repeat {
                    least,
                    most: f64::from(*most).min(self.unlimited).max(least),
                    one_way: *possessive,
                };
                self.repeat(repeat, parts, flags, arrivals, after)
            }
            Part::Group {
                add, remove, parts, ..
            } => self.sequence(parts, flags.changed(*add, *remove), arrivals, after),
            Part::Branch(ways) => self.one_of(ways, flags, arrivals, after),
            Part::Conditional { ways, .. } => self.one_of(ways, flags, arrivals, after),
            Part::Atomic(parts) => {
                let (steps, _) = self.again_and_again(parts, flags, After::THE_END)?;
                Ok((count * steps, Arrivals::ways(count, count)))
            }
            Part::Look { parts, .. } => {
                let (steps, _) = self.again_and_again(parts, flags, After::THE_END)?;
                Ok((count * steps, arrivals))
            }
            Part::Reference(number) => {
                let width = self.groups.get(*number).copied().flatten();
                let width = width.map_or(0.0, |width| width.high.min(self.unlimited));
                refuse_if(self.lines && width > 1.0)?;
                Ok((count * width, Arrivals::ways(count, count)))
            }
            // Places, and what never matches.
            _ => Ok((count, arrivals)),
        }
    }

    /// The steps of what is tried again and again, from one place on.
    fn again_and_again(&mut self, parts: &[Part], flags: Flags, after: After) -> Steps {
        self.again += 1;
        let (steps, then) = self.sequence(parts, flags, Arrivals::ways(1.0, 1.0), after)?;
        self.again -= 1;
        Ok((steps + BEGIN, then))
    }

    /// One of several ways, which is an empty one where nothing has to be there.
    fn one_of(&mut self, ways: &[Parts], flags: Flags, arrivals: Arrivals, after: After) -> Steps {
        let (mut steps, mut count, mut crowd) = (0.0, 0.0_f64, 0.0);
        let (mut before, mut seen) = (Characters::NONE, Characters::NONE);
        let mut tell_apart = true;
        for way in ways {
            let (taken, then) = self.sequence(way, flags, arrivals, after)?;
            let first = after.all_of(way, flags).first;
            tell_apart = tell_apart && !seen.meets(first);
            steps += taken;
            crowd += then.crowd;
            before = before | then.before;
            seen = seen | first;
            count = if tell_apart {
                count.max(then.count)
            } else {
                count + then.count
            };
        }
        let arrived = Arrivals {
            count,
            crowd: count.min(crowd),
            before,
        };
        Ok((steps + arrivals.count * after.tried, arrived))
    }

    fn repeat(
        &mut self,
        repeat: Repeat,
        parts: &[Part],
        flags: Flags,
        arrivals: Arrivals,
        after: After,
    ) -> Steps {
        let Repeat {
            least,
            most,
            one_way,
        } = repeat;
        if let [one] = parts {
            if one.is_single() {
                return self.repeat_single(repeat, Characters::of(one, flags), arrivals, after);
            }
        }
        // Reason: whole numbers that a float holds exactly.
        #[allow(clippy::float_cmp)]
        if (least, most) == (0.0, 1.0) {
            return self.one_of(&[parts.to_vec(), Parts::new()], flags, arrivals, after);
        }
        let count = arrivals.count;
        let after_one = after.all_of(parts, flags);
        let begins_again = After {
            first: after_one.first | after.first,
            tried: after_one.tried + after.tried,
            sure: false,
        };
        let (steps, once) = self.again_and_again(parts, flags, begins_again)?;
        if after.sure && (least <= 1.0 || once.count <= 1.0) {
            return Ok(((count * least + most) * steps, Arrivals::ways(1.0, 1.0)));
        }
        if one_way || (once.count <= 1.0 && !after_one.first.meets(after.first)) {
            let steps = count * most * (steps + after.tried);
            return Ok((steps, Arrivals::ways(count, count)));
        }
        if once.count <= 1.0 {
            let ways = count * (most - least + 1.0);
            return Ok((count * most * steps, Arrivals::ways(ways, ways)));
        }
        // Each time in any of the ways, or not at all. The logarithm is there
        // because the number itself may be too big for a float.
        let ways = count * (most * once.count.ln_1p()).min(100.0).exp();
        Ok((ways * steps, Arrivals::ways(ways, ways)))
    }

    fn repeat_single(
        &self,
        repeat: Repeat,
        characters: Characters,
        arrivals: Arrivals,
        after: After,
    ) -> Steps {
        let Repeat {
            least,
            most,
            one_way,
        } = repeat;
        let Arrivals {
            count, mut crowd, ..
        } = arrivals;
        let (mut steps, mut ways) = (count * most, count * (most - least + 1.0));
        if arrivals.before.meets(characters) {
            let next_line = most > 1.0 && characters.meets(Characters::NEW_LINE);
            refuse_if(self.lines && next_line)?;
            crowd = count;
        } else {
            // It begins behind something that it does not match. So the
            // stretches of the text that it goes through do not overlap.
            let most_of_all = crowd * self.unlimited + count;
            steps = steps.min(most_of_all);
            ways = ways.min(most_of_all);
        }
        let before = if least > 0.0 {
            characters
        } else {
            characters | arrivals.before
        };
        let arrived = |count, crowd| Arrivals {
            count,
            crowd,
            before,
        };
        if after.sure {
            return Ok((steps.min(count * least + most), arrived(1.0, 1.0)));
        }
        if one_way || !characters.meets(after.first) {
            return Ok((steps * after.tried, arrived(count, crowd)));
        }
        Ok((steps, arrived(ways, crowd)))
    }
}

/// How often something is repeated.
#[derive(Clone, Copy)]
struct Repeat {
    least: f64,
    most: f64,
    /// It gives nothing back.
    one_way: bool,
}
