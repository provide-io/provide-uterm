//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;

namespace Provide.Uterm.Patterns;

/// <summary>Writes a pattern of Python's as this platform's engine reads it.</summary>
/// <remarks>
/// What was counted is what is searched for: nothing of the text that the caller gave
/// gets to the engine, whose syntax differs. As everywhere in .NET, a character
/// beyond U+FFFF counts as two where the part that matches it does not name one.
/// </remarks>
internal static class PatternWriter
{
    private const string AsciiWord = "a-zA-Z0-9_";
    private const string Word = @"\p{L}\p{N}_";

    /// <summary>
    /// The end of an atomic group. What stands behind it is always there: where such a
    /// group is the last thing of a repeat, the engine (.NET 10 and 11) does not try
    /// fewer times, and <c>(?>x{1,3})?x</c> is not found in "xxx".
    /// </summary>
    private const string AtomicEnd = ")(?!(?!))";

    public static string Write(ParsedPattern pattern)
    {
        var text = new StringBuilder();
        var inAnyCase = pattern.Flags.HasFlag(PatternFlags.IgnoreCase);
        text.Append(inAnyCase ? "(?i:" : "(?:");
        Write(text, pattern.Parts, pattern.Flags);
        return text.Append(')').ToString();
    }

    private static void Write(StringBuilder text, Sequence sequence, PatternFlags flags)
    {
        foreach (var part in sequence.Parts) Write(text, part, flags);
    }

    private static void Write(StringBuilder text, string begin, Sequence sequence, PatternFlags flags, string end = ")")
    {
        text.Append(begin);
        Write(text, sequence, flags);
        text.Append(end);
    }

    private static void Write(StringBuilder text, Part part, PatternFlags flags)
    {
        switch (part)
        {
            case Literal literal:
                text.Append(Written(literal.Code));
                break;
            case AnyCharacter:
                text.Append(flags.HasFlag(PatternFlags.DotAll) ? @"[\s\S]" : @"[^\n]");
                break;
            case NotLiteral literal:
                WriteSet(text, [new Literal(literal.Code)], true, flags);
                break;
            case CharacterSet set:
                WriteSet(text, set.Items, set.Negated, flags);
                break;
            case Repeat repeat:
                WriteRepeat(text, repeat, flags);
                break;
            case Group group:
                WriteGroup(text, group, flags);
                break;
            case Branch branch:
                for (var i = 0; i < branch.Ways.Count; i++) Write(text, i == 0 ? "(?:" : "|", branch.Ways[i], flags, "");
                text.Append(')');
                break;
            case BackReference reference:
                text.Append(CultureInfo.InvariantCulture, $@"\k<{reference.Number}>");
                break;
            case Conditional conditional:
                Write(text, string.Create(CultureInfo.InvariantCulture, $"(?({conditional.Number})"), conditional.Yes, flags, "|");
                Write(text, "", conditional.No ?? new Sequence(), flags);
                break;
            case AtomicGroup atomic:
                Write(text, "(?>", atomic.Parts, flags, AtomicEnd);
                break;
            case Look look:
                Write(text, (look.Behind ? "(?<" : "(?") + (look.Not ? "!" : "="), look.Parts, flags);
                break;
            case At at:
                text.Append(Written(at.Place, flags));
                break;
            default:
                text.Append("(?!)");
                break;
        }
    }

    private static void WriteGroup(StringBuilder text, Group group, PatternFlags flags)
    {
        var inside = (flags | group.More) & ~group.Fewer;
        var begin = group.Number is { } number ? string.Create(CultureInfo.InvariantCulture, $"(?<{number}>")
            : inside.HasFlag(PatternFlags.IgnoreCase) ? "(?i:"
            : "(?-i:";
        Write(text, begin, group.Parts, inside);
    }

    private static void WriteRepeat(StringBuilder text, Repeat repeat, PatternFlags flags)
    {
        text.Append(repeat.Kind == RepeatKind.Possessive ? "(?>" : "");
        Write(text, "(?:", repeat.Parts, flags);
        // The count has refused whatever has to be there more often than there are characters.
        text.Append(CultureInfo.InvariantCulture, $"{{{repeat.Least},");
        if (repeat.Most <= int.MaxValue) text.Append(repeat.Most.ToString(CultureInfo.InvariantCulture));
        text.Append(repeat.Kind switch
        {
            RepeatKind.Lazy => "}?",
            RepeatKind.Possessive => "}" + AtomicEnd,
            _ => "}",
        });
    }

    private static string Written(Place place, PatternFlags flags)
    {
        var word = flags.HasFlag(PatternFlags.Ascii) ? AsciiWord : Word;
        var lines = flags.HasFlag(PatternFlags.Multiline);
        return place switch
        {
            Place.Beginning => lines ? "(?m:^)" : @"\A",
            Place.BeginningOfText => @"\A",
            Place.Boundary => $"(?:(?<=[{word}])(?![{word}])|(?<![{word}])(?=[{word}]))",
            Place.NoBoundary => $"(?:(?<=[{word}])(?=[{word}])|(?<![{word}])(?![{word}]))",
            Place.End => lines ? "(?m:$)" : @"\Z",
            _ => @"\z",
        };
    }

    private static string Written(int code) => code > char.MaxValue
        ? string.Concat(char.ConvertFromUtf32(code).Select(half => Written(half)))
        : string.Create(CultureInfo.InvariantCulture, $@"\u{code:X4}");

    /// <summary>A set; what it has beyond U+FFFF is two characters here, and so a way of its own.</summary>
    private static void WriteSet(StringBuilder text, IReadOnlyList<ISetItem> items, bool negated, PatternFlags flags)
    {
        var single = new StringBuilder();
        var pairs = new List<string>();
        foreach (var item in items)
        {
            if (item is Category category)
            {
                single.Append(Written(category, flags.HasFlag(PatternFlags.Ascii)));
                continue;
            }

            var (first, last) = item is CodeRange range ? (range.First, range.Last) : (((Literal)item).Code, ((Literal)item).Code);
            if (first <= char.MaxValue) single.Append(Written(first)).Append('-').Append(Written(Math.Min(last, char.MaxValue)));
            if (last > char.MaxValue) pairs.AddRange(Pairs(Math.Max(first, 0x10000), last));
        }

        if (pairs.Count == 0)
        {
            text.Append(negated ? "[^" : "[").Append(single).Append(']');
            return;
        }

        var either = string.Join('|', pairs);
        var others = single.Length == 0 ? "" : $"[{single}]";
        if (!negated)
        {
            text.Append(CultureInfo.InvariantCulture, $"(?>{either}{(others.Length == 0 ? "" : "|")}{others}{AtomicEnd}");
            return;
        }

        // Any other pair as a whole, or one character that is no second half.
        const string high = @"[\uD800-\uDBFF]";
        const string low = @"[\uDC00-\uDFFF]";
        others = others.Length == 0 ? "" : $"(?!{others})";
        text.Append(CultureInfo.InvariantCulture, $@"(?:(?!{either}){others}(?!(?<={high}){low})(?>{high}{low}|[\s\S]{AtomicEnd})");
    }

    /// <summary>The pairs that the characters from one to another are written with.</summary>
    private static IEnumerable<string> Pairs(int first, int last)
    {
        const int half = 0x400;
        for (var code = first; code <= last;)
        {
            var end = Math.Min(last, code | (half - 1));
            var (from, to) = (char.ConvertFromUtf32(code), char.ConvertFromUtf32(end));
            yield return $"{Written(from[0])}[{Written(from[1])}-{Written(to[1])}]";
            code = end + 1;
        }
    }

    /// <summary>A category within a set. What is in none is written out, since a set cannot leave out a part of itself.</summary>
    private static string Written(Category category, bool ascii) => (category.Kind, category.Not, ascii) switch
    {
        (CategoryKind.Digit, false, false) => @"\d",
        (CategoryKind.Digit, true, false) => @"\D",
        (CategoryKind.Digit, false, true) => "0-9",
        (CategoryKind.Digit, true, true) => @"\0-/:-\uFFFF",
        (CategoryKind.Space, false, false) => @"\s\x1C-\x1F",
        (CategoryKind.Space, true, false) =>
            @"\0-\x08\x0E-\x1B!-\x84\x86-\x9F\xA1-\u167F\u1681-\u1FFF\u200B-\u2027\u202A-\u202E\u2030-\u205E\u2060-\u2FFF\u3001-\uFFFF",
        (CategoryKind.Space, false, true) => @"\t-\r\x20",
        (CategoryKind.Space, true, true) => @"\0-\x08\x0E-\x1F!-\uFFFF",
        (_, false, false) => Word,
        (_, true, false) => @"\p{M}\p{Pd}\p{Ps}\p{Pe}\p{Pi}\p{Pf}\p{Po}\p{S}\p{Z}\p{C}\u203F\u2040\u2054\uFE33\uFE34\uFE4D-\uFE4F\uFF3F",
        (_, false, true) => AsciiWord,
        // Without the sign for Kelvin, which would bring in the letter k where case does not count.
        (_, true, true) => @"\0-/:-@\[-^`{-\u2129\u212B-\uFFFF",
    };
}
