//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Patterns;

/// <summary>How a pattern is read; the flags of Python's <c>re</c> that a text pattern may have.</summary>
[Flags]
internal enum PatternFlags
{
    None = 0,
    IgnoreCase = 1,
    Multiline = 2,
    DotAll = 4,
    Verbose = 8,
    Ascii = 16,
    Unicode = 32,
}

/// <summary>A pattern that is not in order: what callers are told, and what Python's parser says of it.</summary>
internal sealed class InvalidPatternException(string said, string message = "not a valid regex") : ArgumentException(message)
{
    /// <summary>Where the mistake is.</summary>
    public string Said { get; } = said;
}

/// <summary>A pattern that is in order, but may take too long.</summary>
internal sealed class CostlyPatternException() : ArgumentException("may take too long");

/// <summary>One part of a pattern, after the operations of Python's <c>re._parser</c>.</summary>
/// <remarks>
/// Two parts are the same where they are equal here: a part that holds a sequence
/// is only ever the same as itself, as in the reference.
/// </remarks>
internal abstract record Part;

/// <summary>What stands for one character of a set.</summary>
internal interface ISetItem;

/// <summary>A character.</summary>
internal sealed record Literal(int Code) : Part, ISetItem;

/// <summary>The characters from one to another.</summary>
internal sealed record CodeRange(int First, int Last) : ISetItem;

/// <summary>What the characters of a category have in common.</summary>
internal enum CategoryKind
{
    Digit,
    Space,
    Word,
}

/// <summary><c>\d</c>, <c>\s</c> and <c>\w</c>, or all but those.</summary>
internal sealed record Category(CategoryKind Kind, bool Not) : ISetItem;

/// <summary>Any character, though not the end of a line without <see cref="PatternFlags.DotAll"/>.</summary>
internal sealed record AnyCharacter : Part;

/// <summary>Any character but one.</summary>
internal sealed record NotLiteral(int Code) : Part;

/// <summary>One of several characters, or none of them.</summary>
internal sealed record CharacterSet(IReadOnlyList<ISetItem> Items, bool Negated) : Part
{
    public bool Equals(CharacterSet? other) => other is not null && Negated == other.Negated && Items.SequenceEqual(other.Items);

    public override int GetHashCode() => Items.Count;
}

/// <summary>Whether a repeat tries much or little first, or keeps what it has got.</summary>
internal enum RepeatKind
{
    Greedy,
    Lazy,
    Possessive,
}

/// <summary>A sequence that is there several times.</summary>
internal sealed record Repeat(RepeatKind Kind, uint Least, uint Most, Sequence Parts) : Part
{
    /// <summary>As often as one likes.</summary>
    public const uint Unlimited = uint.MaxValue;
}

/// <summary>A group with a number, or with flags of its own.</summary>
internal sealed record Group(int? Number, PatternFlags More, PatternFlags Fewer, Sequence Parts) : Part;

/// <summary>One of several ways.</summary>
internal sealed record Branch(IReadOnlyList<Sequence> Ways) : Part;

/// <summary>What a group has matched, once more.</summary>
internal sealed record BackReference(int Number) : Part;

/// <summary>One way if a group has matched, and another if not.</summary>
internal sealed record Conditional(int Number, Sequence Yes, Sequence? No) : Part;

/// <summary>A group that is not tried again once it has matched.</summary>
internal sealed record AtomicGroup(Sequence Parts) : Part;

/// <summary>What has to be ahead or behind, or must not.</summary>
internal sealed record Look(bool Behind, bool Not, Sequence Parts) : Part;

/// <summary>What never matches: <c>(?!)</c>.</summary>
internal sealed record Never : Part;

/// <summary>A place of the text.</summary>
internal enum Place
{
    Beginning,
    BeginningOfText,
    Boundary,
    NoBoundary,
    End,
    EndOfText,
}

/// <summary>Has to be at a place of the text.</summary>
internal sealed record At(Place Place) : Part;

/// <summary>Parts that follow each other.</summary>
internal sealed class Sequence
{
    /// <summary>The widest that a part is said to be, as in the reference.</summary>
    private static readonly UInt128 Widest = (UInt128)1 << 64;

    private (UInt128 Least, UInt128 Most)? _width;

    public List<Part> Parts { get; init; } = [];

    /// <summary>How many characters this matches, at least and at most.</summary>
    /// <param name="groups">The widths of the groups that are closed, by number.</param>
    public (UInt128 Least, UInt128 Most) Width(IReadOnlyList<(UInt128 Least, UInt128 Most)?> groups)
    {
        if (_width is { } known) return known;
        UInt128 least = 0;
        UInt128 most = 0;
        foreach (var part in Parts)
        {
            var (fewest, highest) = WidthOf(part, groups);
            least += fewest;
            most += highest;
        }

        _width = (UInt128.Min(least, Widest), UInt128.Min(most, Widest));
        return _width.Value;
    }

    private static (UInt128 Least, UInt128 Most) WidthOf(Part part, IReadOnlyList<(UInt128 Least, UInt128 Most)?> groups)
    {
        switch (part)
        {
            case Branch branch:
                var ways = branch.Ways.Select(way => way.Width(groups)).ToList();
                return (ways.Min(way => way.Least), ways.Max(way => way.Most));
            case Conditional conditional:
                var yes = conditional.Yes.Width(groups);
                var no = conditional.No?.Width(groups) ?? (0, 0);
                return (UInt128.Min(yes.Least, no.Least), UInt128.Max(yes.Most, no.Most));
            case AtomicGroup atomic:
                return atomic.Parts.Width(groups);
            case Group group:
                return group.Parts.Width(groups);
            case Repeat repeat:
                var once = repeat.Parts.Width(groups);
                return (once.Least * repeat.Least,
                    repeat.Most == Repeat.Unlimited && once.Most > 0 ? Widest : once.Most * repeat.Most);
            case BackReference reference:
                return groups[reference.Number]!.Value;
            case Look or At or Never:
                return (0, 0);
            default:
                return (1, 1);
        }
    }
}

/// <summary>A pattern as it was read.</summary>
/// <param name="Parts">What it is made of.</param>
/// <param name="Flags">Those it was given, and those it sets for itself.</param>
/// <param name="GroupWidths">How many characters each group matches; the first is of no group.</param>
internal sealed record ParsedPattern(
    Sequence Parts, PatternFlags Flags, IReadOnlyList<(UInt128 Least, UInt128 Most)?> GroupWidths);
