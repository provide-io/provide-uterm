//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Patterns;

/// <summary>Counts the steps of a pattern; port of the reference's <c>_patterns._Count</c>.</summary>
/// <remarks>
/// What is counted are the steps of a search from one place on that fails as late as
/// it can. Whatever follows a part is tried again for each way in which that part can
/// match: <c>.*foo.*bar</c> takes millions of steps. There is one way only where the
/// pattern ends, because the search ends with it (<c>.*foo.*</c>), and where what
/// follows cannot match what is repeated (<c>[^:]*:</c>).
/// </remarks>
internal sealed class StepCount
{
    /// <summary>How often a part matches, for the count, that is repeated without a limit.</summary>
    private const int Unlimited = 1000;

    /// <summary>How many steps a search may take from one place on. It is tried from every place of the text.</summary>
    private const double MaxSteps = 12_000;

    /// <summary>What it takes, in steps, to begin with a part that is tried apart from the rest.</summary>
    private const int Begin = 2;

    /// <summary>
    /// A search that begins at the beginning of a line only may take so many for each
    /// character of the line, however long the lines are.
    /// </summary>
    private static readonly int[] LineLengths = [10, 100, 1000];

    private readonly ParsedPattern _pattern;
    private readonly double _unlimited;
    private readonly double _maxSteps;

    /// <summary>
    /// Whether each line is searched from its beginning. If a search may go on in the
    /// next lines, all of them could go through the same ones.
    /// </summary>
    private readonly bool _lines;

    private int _again;

    private StepCount(ParsedPattern pattern, double unlimited, double maxSteps, bool lines = false)
    {
        (_pattern, _unlimited, _maxSteps, _lines) = (pattern, unlimited, maxSteps, lines);
        CountAll(pattern.Parts, pattern.Flags, new Arrivals(), new After());
    }

    /// <summary>How often a search gets to a place of the pattern.</summary>
    /// <param name="Count">How often in all.</param>
    /// <param name="Crowd">How many of them are at the same place of the text, at most.</param>
    /// <param name="Before">What the character before is one of.</param>
    private readonly record struct Arrivals(double Count, double Crowd, Characters Before)
    {
        public Arrivals()
            : this(1, 1, Characters.Every)
        {
        }
    }

    /// <summary>What comes after a place of the pattern.</summary>
    /// <param name="First">What the next character has to be one of.</param>
    /// <param name="Tried">How many parts are tried to find out.</param>
    /// <param name="Sure">Nothing of it can fail.</param>
    private readonly record struct After(Characters First, double Tried, bool Sure)
    {
        public After()
            : this(Characters.Every, 1, true)
        {
        }
    }

    /// <summary>Refuse a pattern that may take too long, whatever it is searched for in.</summary>
    /// <exception cref="CostlyPatternException">It may.</exception>
    public static void RefuseCostly(ParsedPattern pattern)
    {
        if (!IsQuickInLines(pattern)) _ = new StepCount(pattern, Unlimited, MaxSteps);
    }

    private static bool IsQuickInLines(ParsedPattern pattern)
    {
        if (pattern.Parts.Parts is not [At { Place: Place.Beginning or Place.BeginningOfText } begin, ..]) return false;
        var lines = begin.Place == Place.Beginning && pattern.Flags.HasFlag(PatternFlags.Multiline);
        try
        {
            foreach (var length in LineLengths) _ = new StepCount(pattern, length, length * MaxSteps, lines);
            return true;
        }
        catch (CostlyPatternException)
        {
            return false;
        }
    }

    private static void RefuseIf(bool costly)
    {
        if (costly) throw new CostlyPatternException();
    }

    /// <summary>The steps of the parts, one after the other, and how often the search gets past them.</summary>
    private (double Steps, Arrivals Then) CountAll(Sequence sequence, PatternFlags flags, Arrivals arrivals, After after)
    {
        var followedBy = new Stack<After>([after]);
        foreach (var part in Enumerable.Reverse(sequence.Parts)) followedBy.Push(Before(part, flags, followedBy.Peek()));
        var steps = 0.0;
        foreach (var part in sequence.Parts)
        {
            if (followedBy.Pop().Sure) arrivals = new Arrivals { Before = arrivals.Before };
            var (taken, then) = Count(part, flags, arrivals, followedBy.Peek());
            steps += Math.Max(taken, arrivals.Count);
            RefuseIf(steps > _maxSteps);
            arrivals = then;
        }

        return (steps, arrivals);
    }

    private (double Steps, Arrivals Then) Count(Part part, PatternFlags flags, Arrivals arrivals, After after)
    {
        var count = arrivals.Count;
        if (Characters.Of(part, flags) is { } characters)
        {
            RefuseIf(_lines && _again > 0 && characters.Meets(Characters.NewLine));
            return (count, arrivals with { Before = characters });
        }

        switch (part)
        {
            case Repeat repeat:
                return CountRepeat(repeat, flags, arrivals, after);
            case Group group:
                return CountAll(group.Parts, (flags | group.More) & ~group.Fewer, arrivals, after);
            case Branch branch:
                return CountOneOf(branch.Ways, flags, arrivals, after);
            case Conditional conditional:
                return CountOneOf([conditional.Yes, conditional.No ?? new Sequence()], flags, arrivals, after);
            case AtomicGroup atomic:
                return (count * CountAgain(atomic.Parts, flags, new After()).Steps, new Arrivals(count, count, Characters.Every));
            case Look look:
                return (count * CountAgain(look.Parts, flags, new After()).Steps, arrivals);
            case BackReference reference:
                var width = Math.Min((double)_pattern.GroupWidths[reference.Number]!.Value.Most, _unlimited);
                RefuseIf(_lines && width > 1);
                return (count * width, new Arrivals(count, count, Characters.Every));
            default:
                return (count, arrivals); // a place, such as ^ and \b
        }
    }

    /// <summary>The steps of what is tried again and again, from one place on.</summary>
    private (double Steps, Arrivals Then) CountAgain(Sequence parts, PatternFlags flags, After after)
    {
        _again++;
        var (steps, then) = CountAll(parts, flags, new Arrivals(), after);
        _again--;
        return (steps + Begin, then);
    }

    /// <summary>One of several ways.</summary>
    private (double Steps, Arrivals Then) CountOneOf(
        IReadOnlyList<Sequence> ways, PatternFlags flags, Arrivals arrivals, After after)
    {
        var (steps, count, crowd) = (0.0, 0.0, 0.0);
        var (before, seen) = (default(Characters), default(Characters));
        var tellApart = true;
        foreach (var way in ways)
        {
            var (taken, then) = CountAll(way, flags, arrivals, after);
            var first = Before(way, flags, after).First;
            tellApart = tellApart && !seen.Meets(first);
            (steps, crowd) = (steps + taken, crowd + then.Crowd);
            (before, seen) = (before | then.Before, seen | first);
            count = tellApart ? Math.Max(count, then.Count) : count + then.Count;
        }

        return (steps + (arrivals.Count * after.Tried), new Arrivals(count, Math.Min(count, crowd), before));
    }

    private (double Steps, Arrivals Then) CountRepeat(Repeat repeat, PatternFlags flags, Arrivals arrivals, After after)
    {
        double least = repeat.Least;
        var most = Math.Max(least, Math.Min(repeat.Most, _unlimited));
        var (count, oneWay) = (arrivals.Count, repeat.Kind == RepeatKind.Possessive);
        if (repeat.Parts.Parts is [var single] && Characters.Of(single, flags) is { } characters)
        {
            return CountRepeatOfOne(least, most, characters, oneWay, arrivals, after);
        }

        if (least == 0 && most == 1) return CountOneOf([repeat.Parts, new Sequence()], flags, arrivals, after);
        var afterOne = Before(repeat.Parts, flags, after);
        var beginsAgain = new After(afterOne.First | after.First, afterOne.Tried + after.Tried, false);
        var (steps, once) = CountAgain(repeat.Parts, flags, beginsAgain);
        if (after.Sure && (least <= 1 || once.Count <= 1)) return (((count * least) + most) * steps, new Arrivals());
        if (oneWay || (once.Count <= 1 && !afterOne.First.Meets(after.First)))
        {
            return (count * most * (steps + after.Tried), new Arrivals(count, count, Characters.Every));
        }

        if (once.Count <= 1)
        {
            var times = count * (most - least + 1);
            return (count * most * steps, new Arrivals(times, times, Characters.Every));
        }

        // Each time in any of the ways, or not at all. The logarithm is there
        // because the number itself may be too big.
        var ways = count * Math.Exp(Math.Min(most * Math.Log(once.Count + 1), 100));
        return (ways * steps, new Arrivals(ways, ways, Characters.Every));
    }

    private (double Steps, Arrivals Then) CountRepeatOfOne(
        double least, double most, Characters characters, bool oneWay, Arrivals arrivals, After after)
    {
        var (count, crowd) = (arrivals.Count, arrivals.Crowd);
        var (steps, ways) = (count * most, count * (most - least + 1));
        if (arrivals.Before.Meets(characters))
        {
            RefuseIf(_lines && most > 1 && characters.Meets(Characters.NewLine));
            crowd = count;
        }
        else
        {
            // It begins behind something that it does not match. So the stretches
            // of the text that it goes through do not overlap.
            var mostOfAll = (crowd * _unlimited) + count;
            (steps, ways) = (Math.Min(steps, mostOfAll), Math.Min(ways, mostOfAll));
        }

        var before = least > 0 ? characters : characters | arrivals.Before;
        if (after.Sure) return (Math.Min(steps, (count * least) + most), new Arrivals(1, 1, before));
        return oneWay || !characters.Meets(after.First)
            ? (steps * after.Tried, new Arrivals(count, crowd, before))
            : (steps, new Arrivals(ways, crowd, before));
    }

    private static After Before(Sequence sequence, PatternFlags flags, After after) =>
        Enumerable.Reverse(sequence.Parts).Aggregate(after, (then, part) => Before(part, flags, then));

    /// <summary>What comes after a place where <paramref name="part"/> is, and then <paramref name="after"/>.</summary>
    private static After Before(Part part, PatternFlags flags, After after)
    {
        if (Characters.Of(part, flags) is { } characters) return new After(characters, 1, false);
        switch (part)
        {
            case At:
                return new After(after.First, after.Tried + 1, false);
            case Group group:
                return Before(group.Parts, (flags | group.More) & ~group.Fewer, after);
            case AtomicGroup atomic:
                return Before(atomic.Parts, flags, after);
            case Branch branch:
                return OneOf([.. branch.Ways.Select(way => Before(way, flags, after))]);
            case Repeat { Least: 0 } repeat:
                return OneOf([Before(repeat.Parts, flags, after), after]);
            case Repeat repeat:
                return Before(repeat.Parts, flags, after);
            default:
                return new After(Characters.Every, after.Tried + 1, false);
        }
    }

    private static After OneOf(After[] ways) => new(
        ways.Aggregate(default(Characters), (first, way) => first | way.First), ways.Sum(way => way.Tried), ways.Any(way => way.Sure));
}
