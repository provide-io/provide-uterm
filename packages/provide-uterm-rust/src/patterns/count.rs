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

#[cfg(test)]
mod tests {
    // Reason: tests assert exact whole-number step counts and expect successful calculations.
    #![allow(clippy::expect_used, clippy::float_cmp)]

    use super::*;

    fn counter(groups: &[Option<Width>]) -> Count<'_> {
        Count {
            groups,
            unlimited: UNLIMITED,
            max_steps: MAX_STEPS,
            lines: true,
            again: 0,
        }
    }

    fn letter(c: char) -> Part {
        Part::Literal(u32::from(c))
    }

    #[test]
    fn a_boundary_costs_a_step_and_preserves_the_next_character() {
        let next = After::THE_END.and_before(&letter('x'), Flags::NONE);
        let edge = next.and_before(&Part::At(Place::WordEdge), Flags::NONE);
        assert_eq!(edge.tried, 2.0);
        assert_eq!(edge.first, next.first);
        assert!(!edge.sure);

        let reference = edge.and_before(&Part::Reference(1), Flags::NONE);
        assert_eq!(reference.tried, 3.0);
        assert_eq!(reference.first, Characters::EVERY);
        assert!(!reference.sure);
    }

    #[test]
    fn a_text_anchor_allows_a_single_long_search() {
        let run = Part::Repeat {
            least: 13_000,
            most: 13_000,
            possessive: false,
            parts: vec![letter('x')],
        };
        assert_eq!(
            check(std::slice::from_ref(&run), &[], Flags::NONE),
            Err(Costly)
        );
        assert_eq!(
            check(&[Part::At(Place::TextStart), run], &[], Flags::NONE),
            Ok(())
        );
    }

    #[test]
    fn a_skippable_final_run_keeps_the_previous_character() {
        let run = Part::Repeat {
            least: 0,
            most: 2,
            possessive: false,
            parts: vec![letter('x')],
        };
        let arrivals = Arrivals {
            before: Characters::NEW_LINE,
            ..Arrivals::ways(4.0, 2.0)
        };
        let (_, then) = counter(&[])
            .sequence(&[run], Flags::NONE, arrivals, After::THE_END)
            .expect("short run");
        assert_eq!(then.count, 1.0);
        assert_eq!(
            then.before,
            Characters::NEW_LINE | Characters::of(&letter('x'), Flags::NONE)
        );
    }

    #[test]
    fn lookahead_charges_each_arrival_without_consuming_input() {
        let mut count = counter(&[]);
        let look = Part::Look {
            behind: false,
            parts: vec![letter('x')],
        };
        let arrivals = Arrivals::ways(4.0, 2.0);
        let (steps, then) = count
            .part(&look, Flags::NONE, arrivals, After::THE_END)
            .expect("short lookahead");
        assert_eq!(steps, 12.0);
        assert_eq!(then.count, arrivals.count);
        assert_eq!(then.crowd, arrivals.crowd);
        assert_eq!(count.again, 0);
    }

    #[test]
    fn line_searches_can_cross_a_newline_once_outside_repetition() {
        let newline = letter('\n');
        let mut count = counter(&[]);
        assert!(count
            .part(
                &newline,
                Flags::NONE,
                Arrivals::ways(1.0, 1.0),
                After::THE_END
            )
            .is_ok());
        assert!(count
            .again_and_again(&[newline], Flags::NONE, After::THE_END)
            .is_err());
    }

    #[test]
    fn only_line_searches_limit_references_to_one_character() {
        let groups = [
            None,
            Some(Width {
                low: 1.0,
                high: 1.0,
            }),
            Some(Width {
                low: 2.0,
                high: 2.0,
            }),
        ];
        let mut count = counter(&groups);
        let mut reference = |lines, number| {
            count.lines = lines;
            count
                .part(
                    &Part::Reference(number),
                    Flags::NONE,
                    Arrivals::ways(2.0, 1.0),
                    After::THE_END,
                )
                .map(|(steps, _)| steps)
        };
        assert_eq!(reference(true, 0), Ok(0.0));
        assert_eq!(reference(true, 1), Ok(2.0));
        assert_eq!(reference(true, 2), Err(Costly));
        assert_eq!(reference(false, 2), Ok(4.0));
    }

    #[test]
    fn alternatives_charge_both_branches_and_the_following_step() {
        let ways = [vec![letter('x')], vec![letter('y'), letter('z')]];
        let (steps, then) = counter(&[])
            .one_of(&ways, Flags::NONE, Arrivals::ways(1.0, 1.0), After::THE_END)
            .expect("disjoint alternatives");
        assert_eq!(steps, 4.0);
        assert_eq!(then.count, 1.0);
        assert_eq!(then.crowd, 1.0);
    }

    fn pair_cost(after: After, one_way: bool) -> (f64, Arrivals) {
        let repeat = Repeat {
            least: 2.0,
            most: 5.0,
            one_way,
        };
        counter(&[])
            .repeat(
                repeat,
                &[letter('x'), letter('y')],
                Flags::NONE,
                Arrivals::ways(3.0, 2.0),
                after,
            )
            .expect("a bounded pair")
    }

    #[test]
    fn a_pair_can_give_back_repetitions_only_when_the_suffix_overlaps() {
        // Each pair costs two characters and two steps to restart.
        let (steps, then) = pair_cost(After::THE_END, false);
        assert_eq!(steps, 44.0);
        assert_eq!(then.count, 1.0);

        let overlap = After::THE_END.and_before(&letter('x'), Flags::NONE);
        let (steps, then) = pair_cost(overlap, false);
        assert_eq!(steps, 60.0);
        // Three arrivals can each stop after two, three, four or five pairs.
        assert_eq!(then.count, 12.0);
        assert_eq!(then.crowd, 12.0);

        let distinct = After::THE_END.and_before(&letter('z'), Flags::NONE);
        for (after, one_way) in [(distinct, false), (overlap, true)] {
            let (steps, then) = pair_cost(after, one_way);
            assert_eq!(steps, 75.0);
            assert_eq!(then.count, 3.0);
        }
    }

    #[test]
    fn repeated_overlapping_choices_count_each_possible_stop() {
        let repeat = Repeat {
            least: 2.0,
            most: 4.0,
            one_way: false,
        };
        let choices = Part::Branch(vec![vec![letter('x')], vec![letter('x'), letter('y')]]);
        let after = After::THE_END.and_before(&letter('z'), Flags::NONE);
        let (steps, then) = counter(&[])
            .repeat(
                repeat,
                &[choices],
                Flags::NONE,
                Arrivals::ways(3.0, 2.0),
                after,
            )
            .expect("bounded alternatives");
        // Four rounds of two choices or stopping, from three arrivals.
        // The logarithmic estimate may round by a few units in the last place.
        assert!((then.count - 243.0).abs() < 1e-9);
        assert!((steps - 1944.0).abs() < 1e-9);
    }

    #[test]
    fn optional_newline_is_distinct_from_repeated_line_crossings() {
        let mut repeat = Repeat {
            least: 0.0,
            most: 1.0,
            one_way: false,
        };
        let run = |repeat| {
            counter(&[]).repeat_single(
                repeat,
                Characters::NEW_LINE,
                Arrivals::ways(1.0, 1.0),
                After::THE_END,
            )
        };
        assert!(run(repeat).is_ok());
        repeat.most = 2.0;
        assert!(run(repeat).is_err());
    }

    #[test]
    fn non_overlapping_runs_share_a_single_span_per_crowd() {
        let repeat = Repeat {
            least: 2.0,
            most: 10.0,
            one_way: false,
        };
        let arrivals = Arrivals {
            before: Characters::NEW_LINE,
            ..Arrivals::ways(5.0, 2.0)
        };
        let mut count = counter(&[]);
        count.unlimited = 10.0;
        let x = Characters::of(&letter('x'), Flags::NONE);
        let overlap = After::THE_END.and_before(&letter('x'), Flags::NONE);
        let (steps, then) = count
            .repeat_single(repeat, x, arrivals, overlap)
            .expect("bounded span");
        assert_eq!(steps, 25.0);
        assert_eq!(then.count, 25.0);
        let (steps, _) = count
            .repeat_single(repeat, x, arrivals, After::THE_END)
            .expect("final span");
        assert_eq!(steps, 20.0);
    }
}
