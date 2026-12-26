//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Patterns;

/// <content>What begins with a parenthesis.</content>
internal sealed partial class PatternParser
{
    private const string UnexpectedEnd = "unexpected end of pattern";

    private void ReadGroup(List<Part> parts, ref bool verbose, bool first)
    {
        var start = _reader.Place - 1;
        if (!_reader.Match("?"))
        {
            parts.Add(ReadNumbered(null, verbose, start));
            return;
        }

        var kind = _reader.Get() ?? throw _reader.Error(UnexpectedEnd);
        switch (kind)
        {
            case "P":
                parts.Add(ReadNamed(verbose, start));
                break;
            case ":":
                parts.Add(new Group(null, PatternFlags.None, PatternFlags.None, ReadToEnd(verbose, start)));
                break;
            case ">":
                parts.Add(new AtomicGroup(ReadToEnd(verbose, start)));
                break;
            case "#":
                SkipComment(start);
                break;
            case "=" or "!" or "<":
                parts.Add(ReadLook(kind, verbose, start));
                break;
            case "(":
                parts.Add(ReadConditional(verbose, start));
                break;
            case "-":
                parts.Add(ReadWithFlags(kind, verbose, start)!);
                break;
            default:
                if (FlagOf(kind) is null) throw _reader.Error("unknown extension ?" + kind, CodePoints.Count(kind) + 1);
                if (ReadWithFlags(kind, verbose, start) is { } group)
                {
                    parts.Add(group);
                    break;
                }

                if (!first || parts.Count > 0)
                {
                    throw _reader.Error("global flags not at the start of the expression", _reader.Place - start);
                }

                verbose = _flags.HasFlag(PatternFlags.Verbose);
                break;
        }
    }

    private Sequence ReadToEnd(bool verbose, int start)
    {
        var parts = ReadWays(verbose);
        ExpectEnd(start);
        return parts;
    }

    private void ExpectEnd(int start)
    {
        if (!_reader.Match(")")) throw _reader.Error("missing ), unterminated subpattern", _reader.Place - start);
    }

    private Group ReadNumbered(string? name, bool verbose, int start)
    {
        var number = _widths.Count;
        _widths.Add(null);
        if (name is not null && !_names.TryAdd(name, number))
        {
            throw _reader.Error(
                $"redefinition of group name {Quoted(name)} as group {number}; was group {_names[name]}", CodePoints.Count(name) + 1);
        }

        var parts = ReadToEnd(verbose, start);
        _widths[number] = parts.Width(_widths);
        return new Group(number, PatternFlags.None, PatternFlags.None, parts);
    }

    private Part ReadNamed(bool verbose, int start)
    {
        if (_reader.Match("<"))
        {
            var name = _reader.GetName(">");
            RefuseBadName(name);
            return ReadNumbered(name, verbose, start);
        }

        if (_reader.Match("="))
        {
            var name = _reader.GetName(")");
            RefuseBadName(name);
            return Reference(NumberOf(name), CodePoints.Count(name) + 1);
        }

        var kind = _reader.Get() ?? throw _reader.Error(UnexpectedEnd);
        throw _reader.Error("unknown extension ?P" + kind, CodePoints.Count(kind) + 2);
    }

    private int NumberOf(string name) => _names.TryGetValue(name, out var number)
        ? number
        : throw _reader.Error("unknown group name " + Quoted(name), CodePoints.Count(name) + 1);

    private void RefuseBadName(string name)
    {
        for (var i = 0; i < name.Length; i += char.IsSurrogatePair(name, i) ? 2 : 1)
        {
            if (!IsNameCharacter(CharUnicodeInfo.GetUnicodeCategory(name, i), i == 0) && name[i] != '_')
            {
                throw _reader.Error("bad character in group name " + Quoted(name), CodePoints.Count(name) + 1);
            }
        }
    }

    private static bool IsNameCharacter(UnicodeCategory category, bool first) => category switch
    {
        <= UnicodeCategory.OtherLetter or UnicodeCategory.LetterNumber => true,
        UnicodeCategory.NonSpacingMark or UnicodeCategory.SpacingCombiningMark
            or UnicodeCategory.DecimalDigitNumber or UnicodeCategory.ConnectorPunctuation => !first,
        _ => false,
    };

    private static string Quoted(string name) =>
        name.Contains('\'', StringComparison.Ordinal) && !name.Contains('"', StringComparison.Ordinal)
            ? $"\"{name.Replace("\\", "\\\\", StringComparison.Ordinal)}\""
            : $"'{name.Replace("\\", "\\\\", StringComparison.Ordinal).Replace("'", "\\'", StringComparison.Ordinal)}'";

    private void SkipComment(int start)
    {
        do
        {
            if (_reader.Next is null) throw _reader.Error("missing ), unterminated comment", _reader.Place - start);
        }
        while (_reader.Get() != ")");
    }

    private Part ReadLook(string kind, bool verbose, int start)
    {
        var behind = kind == "<";
        if (behind)
        {
            kind = _reader.Get() ?? throw _reader.Error(UnexpectedEnd);
            if (kind is not ("=" or "!")) throw _reader.Error("unknown extension ?<" + kind, CodePoints.Count(kind) + 2);
        }

        var outer = _groupsBeforeLookBehind;
        if (behind) _groupsBeforeLookBehind ??= _widths.Count;
        var parts = ReadWays(verbose);
        _groupsBeforeLookBehind = outer;
        ExpectEnd(start);
        if (kind == "!" && parts.Parts.Count == 0) return new Never();
        if (behind) _behind.Add(parts);
        return new Look(behind, kind == "!", parts);
    }

    private Conditional ReadConditional(bool verbose, int start)
    {
        var name = _reader.GetName(")");
        var number = name.All(char.IsAsciiDigit) ? ConditionNumber(name) : ConditionName(name);
        RefuseItsOwnLookBehind(number);
        var yes = ReadParts(verbose);
        var no = _reader.Match("|") ? ReadParts(verbose) : null;
        if (_reader.Next == "|") throw _reader.Error("conditional backref with more than two branches");
        ExpectEnd(start);
        return new Conditional(number, yes, no);
    }

    private int ConditionName(string name)
    {
        RefuseBadName(name);
        return NumberOf(name);
    }

    private int ConditionNumber(string digits)
    {
        var trimmed = digits.TrimStart('0');
        if (trimmed.Length == 0) throw _reader.Error("bad group number", digits.Length + 1);
        if (!ulong.TryParse(trimmed, NumberStyles.None, CultureInfo.InvariantCulture, out var number) || number >= MostGroups)
        {
            throw _reader.Error("invalid group reference " + trimmed, digits.Length + 1);
        }

        _conditions.Add(((int)number, _reader.Place - digits.Length - 1));
        return (int)number;
    }

    private static PatternFlags? FlagOf(string letter) => letter switch
    {
        "i" => PatternFlags.IgnoreCase,
        "m" => PatternFlags.Multiline,
        "s" => PatternFlags.DotAll,
        "x" => PatternFlags.Verbose,
        "a" => PatternFlags.Ascii,
        "u" => PatternFlags.Unicode,
        "L" => PatternFlags.None,
        _ => null,
    };

    /// <summary>A group with flags of its own, or null where the flags are those of the whole pattern.</summary>
    private Group? ReadWithFlags(string letter, bool verbose, int start)
    {
        var (more, fewer) = (PatternFlags.None, PatternFlags.None);
        while (letter is not (")" or "-" or ":"))
        {
            if (letter == "L") throw _reader.Error("bad inline flags: cannot use 'L' flag with a str pattern");
            more |= FlagOf(letter)!.Value;
            if (more.HasFlag(PatternFlags.Ascii | PatternFlags.Unicode))
            {
                throw _reader.Error("bad inline flags: flags 'a', 'u' and 'L' are incompatible");
            }

            letter = NextFlag("missing -, : or )", ")-:");
        }

        if (letter == ")")
        {
            _flags |= more;
            return null;
        }

        if (letter == "-")
        {
            letter = NextFlag("missing flag", "");
            while (letter != ":")
            {
                if (letter is "a" or "u" or "L")
                {
                    throw _reader.Error("bad inline flags: cannot turn off flags 'a', 'u' and 'L'");
                }

                fewer |= FlagOf(letter)!.Value;
                letter = NextFlag("missing :", ":");
            }
        }

        if ((more & fewer) != 0) throw _reader.Error("bad inline flags: flag turned on and off", 1);
        verbose = (verbose || more.HasFlag(PatternFlags.Verbose)) && !fewer.HasFlag(PatternFlags.Verbose);
        return new Group(null, more, fewer, ReadToEnd(verbose, start));
    }

    private string NextFlag(string missing, string ends)
    {
        var letter = _reader.Get() ?? throw _reader.Error(missing);
        if (FlagOf(letter) is not null || (letter.Length == 1 && ends.Contains(letter, StringComparison.Ordinal))) return letter;
        var isLetter = CharUnicodeInfo.GetUnicodeCategory(letter, 0) <= UnicodeCategory.OtherLetter;
        throw _reader.Error(isLetter ? "unknown flag" : missing, CodePoints.Count(letter));
    }
}
