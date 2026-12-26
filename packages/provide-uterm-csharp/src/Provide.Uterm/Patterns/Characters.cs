//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;

namespace Provide.Uterm.Patterns;

/// <summary>
/// The characters that a part may match: one bit for each ASCII character, and one
/// for each kind of others.
/// </summary>
internal readonly record struct Characters(UInt128 Ascii, Others Others)
{
    public static readonly Characters Every = new(UInt128.MaxValue, Others.All);
    public static readonly Characters NewLine = new(Bits("\n"), Others.None);

    private static readonly UInt128 Upper = Bits("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    private static readonly UInt128 Separators = Bits("\x1c\x1d\x1e\x1f");

    /// <summary>The letters that are an i, a k and an s without regard to case.</summary>
    private static readonly (UInt128 Letters, string Alike, Others Kind)[] SameLetters =
    [
        (Bits("iI"), "\u0130\u0131", Others.LikeI),
        (Bits("kK"), "\u212a", Others.LikeK),
        (Bits("sS"), "\u017f", Others.LikeS),
    ];

    public bool HasNone => Ascii == 0 && Others == Others.None;

    public static Characters operator |(Characters a, Characters b) => new(a.Ascii | b.Ascii, a.Others | b.Others);

    public static Characters operator &(Characters a, Characters b) => new(a.Ascii & b.Ascii, a.Others & b.Others);

    public static Characters operator ~(Characters a) => new(~a.Ascii, ~a.Others & Others.All);

    /// <summary>Whether one character may be of both.</summary>
    public bool Meets(Characters other) => !(this & other).HasNone;

    /// <summary>All that a part may match that stands for one character, and maybe some more; null for any other part.</summary>
    public static Characters? Of(Part part, PatternFlags flags) => part switch
    {
        AnyCharacter => flags.HasFlag(PatternFlags.DotAll) ? Every : ~NewLine,
        Literal literal => Of([literal], false, flags),
        NotLiteral literal => Of([new Literal(literal.Code)], true, flags),
        CharacterSet set => Of(set.Items, set.Negated, flags),
        _ => null,
    };

    private static Characters Of(IReadOnlyList<ISetItem> items, bool negated, PatternFlags flags)
    {
        var (may, surely) = (default(Characters), default(Characters));
        foreach (var item in items)
        {
            if (item is Category category)
            {
                var matched = Of(category, flags);
                (may, surely) = (may | matched, surely | matched);
                continue;
            }

            var (first, last) = item is CodeRange range ? (range.First, range.Last) : (((Literal)item).Code, ((Literal)item).Code);
            var exactly = new Characters(Between(first, last), Others.None);
            var all = exactly | new Characters(0, Beyond(first, last));
            surely |= exactly;
            may |= flags.HasFlag(PatternFlags.IgnoreCase) ? all.InAnyCase() : all;
        }

        return negated ? ~surely : may;
    }

    private static Characters Of(Category category, PatternFlags flags)
    {
        var characters = category.Kind switch
        {
            CategoryKind.Digit => new Characters(Bits("0123456789"), Others.Digits),
            CategoryKind.Space => new Characters(Bits(" \t\n\r\v\f") | Separators, Others.Spaces),
            _ => new Characters(
                Bits("0123456789_") | Upper | (Upper << 32),
                Others.Digits | Others.Letters | Others.LikeI | Others.LikeK | Others.LikeS),
        };
        if (flags.HasFlag(PatternFlags.Ascii)) characters = new Characters(characters.Ascii & ~Separators, Others.None);
        return category.Not ? ~characters : characters;
    }

    private static UInt128 Bits(string characters) =>
        characters.Aggregate((UInt128)0, (bits, character) => bits | ((UInt128)1 << character));

    private static UInt128 Between(int first, int last)
    {
        UInt128 bits = 0;
        for (var code = first; code <= Math.Min(last, 127); code++) bits |= (UInt128)1 << code;
        return bits;
    }

    /// <summary>Which kinds of characters a range may have that are not ASCII.</summary>
    private static Others Beyond(int first, int last)
    {
        if (last < 128) return Others.None;
        if (first < last) return Others.All;
        foreach (var (_, alike, kind) in SameLetters)
        {
            if (first <= char.MaxValue && alike.Contains((char)first)) return kind;
        }

        return CharUnicodeInfo.GetUnicodeCategory(first) switch
        {
            UnicodeCategory.DecimalDigitNumber => Others.Digits,
            <= UnicodeCategory.OtherLetter or UnicodeCategory.LetterNumber or UnicodeCategory.OtherNumber => Others.Letters,
            UnicodeCategory.SpaceSeparator or UnicodeCategory.LineSeparator or UnicodeCategory.ParagraphSeparator => Others.Spaces,
            _ => first == '\u0085' ? Others.Spaces : Others.Rest,
        };
    }

    private Characters InAnyCase()
    {
        var any = new Characters(Ascii | ((Ascii & Upper) << 32) | ((Ascii >> 32) & Upper), Others);
        foreach (var (letters, _, kind) in SameLetters)
        {
            var same = new Characters(letters, kind);
            if (any.Meets(same)) any |= same;
        }

        // One letter, the iota, is also a mark below others, which is no letter.
        const Others letterOrMark = Others.Letters | Others.Rest;
        return (any.Others & letterOrMark) == 0 ? any : any with { Others = any.Others | letterOrMark };
    }
}

/// <summary>The kinds of characters that are not ASCII.</summary>
[Flags]
internal enum Others
{
    None = 0,
    Digits = 1,
    Letters = 2,
    Spaces = 4,
    Rest = 8,
    LikeI = 16,
    LikeK = 32,
    LikeS = 64,
    All = 127,
}
