//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Patterns;

/// <summary>Reads a pattern as Python does; port of <c>re._parser</c>.</summary>
/// <remarks>
/// The callers' patterns are Python's in every port, and how long one may take can
/// only be told from its parts. <c>\N{name}</c> is refused: this platform does not
/// know the names of the characters.
/// </remarks>
internal sealed partial class PatternParser
{
    private const string Digits = "0123456789";
    private const string OctalDigits = "01234567";
    private const string HexDigits = "0123456789abcdefABCDEF";
    private const string WhiteSpace = " \t\n\r\v\f";

    /// <summary>There can be no group with this number or a higher one.</summary>
    private const ulong MostGroups = 1_073_741_823;

    private readonly PatternReader _reader;
    private readonly Dictionary<string, int> _names = new(StringComparer.Ordinal);
    private readonly List<(UInt128 Least, UInt128 Most)?> _widths = [null];
    private readonly List<Sequence> _behind = [];
    private readonly List<(int Number, int Place)> _conditions = [];
    private int? _groupsBeforeLookBehind;
    private PatternFlags _flags;

    private PatternParser(string pattern, PatternFlags flags)
    {
        _reader = new PatternReader(pattern);
        _flags = flags;
    }

    /// <exception cref="InvalidPatternException">It is not in order.</exception>
    public static ParsedPattern Parse(string pattern, PatternFlags flags = PatternFlags.None) =>
        new PatternParser(pattern, flags).Read();

    private ParsedPattern Read()
    {
        var parts = ReadWays(_flags.HasFlag(PatternFlags.Verbose), outermost: true);
        if (_flags.HasFlag(PatternFlags.Ascii | PatternFlags.Unicode))
        {
            const string both = "ASCII and UNICODE flags are incompatible";
            throw new InvalidPatternException(both, both);
        }

        if (_reader.Next is not null) throw _reader.Error("unbalanced parenthesis");
        foreach (var (number, place) in _conditions)
        {
            if (number >= _widths.Count) throw _reader.ErrorAt($"invalid group reference {number}", place);
        }

        if (_behind.Select(sequence => sequence.Width(_widths)).Any(width => width.Least != width.Most))
        {
            throw new InvalidPatternException("look-behind requires fixed-width pattern");
        }

        return new ParsedPattern(parts, _flags, _widths);
    }

    /// <summary>One way, or several with a bar between them.</summary>
    private Sequence ReadWays(bool verbose, bool outermost = false)
    {
        List<Sequence> ways = [ReadParts(verbose, outermost)];
        while (_reader.Match("|"))
        {
            // What the beginning of the pattern set holds from here on.
            if (outermost) verbose = _flags.HasFlag(PatternFlags.Verbose);
            ways.Add(ReadParts(verbose));
        }

        if (ways.Count == 1) return ways[0];
        var whole = new Sequence();
        // What all the ways begin with comes before them.
        while (ways.All(way => way.Parts.Count > 0 && way.Parts[0].Equals(ways[0].Parts[0])))
        {
            whole.Parts.Add(ways[0].Parts[0]);
            ways.ForEach(way => way.Parts.RemoveAt(0));
        }

        whole.Parts.Add(ways.All(way => way.Parts is [Literal or CharacterSet { Negated: false }])
            ? new CharacterSet(
                [.. ways.SelectMany(way => way.Parts[0] is CharacterSet set ? set.Items : [(Literal)way.Parts[0]]).Distinct()], false)
            : new Branch(ways));
        return whole;
    }

    private Sequence ReadParts(bool verbose, bool first = false)
    {
        var parts = new List<Part>();
        while (_reader.Next is { } sign && sign is not ("|" or ")"))
        {
            _reader.Get();
            if (verbose && WhiteSpace.Contains(sign, StringComparison.Ordinal)) continue;
            if (verbose && sign == "#")
            {
                while (_reader.Get() is not (null or "\n"))
                {
                    // A comment goes to the end of its line.
                }

                continue;
            }

            switch (sign)
            {
                case ['\\', ..]:
                    parts.Add(ReadEscape(sign));
                    break;
                case "[":
                    parts.Add(ReadSet());
                    break;
                case "*" or "+" or "?" or "{":
                    ReadRepeat(sign, parts);
                    break;
                case ".":
                    parts.Add(new AnyCharacter());
                    break;
                case "(":
                    ReadGroup(parts, ref verbose, first);
                    break;
                case "^":
                    parts.Add(new At(Place.Beginning));
                    break;
                case "$":
                    parts.Add(new At(Place.End));
                    break;
                default:
                    parts.Add(new Literal(Code(sign)));
                    break;
            }
        }

        // A group without a number or flags is no more than what is in it.
        return new Sequence
        {
            Parts = [.. parts.SelectMany(part => IsPlain(part) ? ((Group)part).Parts.Parts : (IEnumerable<Part>)[part])],
        };
    }

    private static bool IsPlain(Part part) =>
        part is Group { Number: null, More: PatternFlags.None, Fewer: PatternFlags.None };

    private void ReadRepeat(string sign, List<Part> parts)
    {
        var here = _reader.Place;
        var (least, most) = (0u, Repeat.Unlimited);
        if (sign == "?") most = 1;
        if (sign == "+") least = 1;
        if (sign == "{")
        {
            if (ReadTimes() is not { } times)
            {
                _reader.Seek(here);
                parts.Add(new Literal('{'));
                return;
            }

            least = Times(times.Least, 0);
            most = Times(times.Most, Repeat.Unlimited);
            if (most < least) throw _reader.Error("min repeat greater than max repeat", _reader.Place - here);
        }

        var length = _reader.Place - here + 1;
        if (parts.Count == 0 || parts[^1] is At) throw _reader.Error("nothing to repeat", length);
        if (parts[^1] is Repeat) throw _reader.Error("multiple repeat", length);
        var again = IsPlain(parts[^1]) ? ((Group)parts[^1]).Parts : new Sequence { Parts = [parts[^1]] };
        var kind = _reader.Match("?") ? RepeatKind.Lazy : _reader.Match("+") ? RepeatKind.Possessive : RepeatKind.Greedy;
        parts[^1] = new Repeat(kind, least, most, again);
    }

    /// <summary>What is in the braces behind a part, or null if they are braces and no more.</summary>
    private (string Least, string Most)? ReadTimes()
    {
        if (_reader.Next == "}") return null;
        var least = _reader.GetWhile(Digits);
        var most = _reader.Match(",") ? _reader.GetWhile(Digits) : least;
        return _reader.Match("}") ? (least, most) : null;
    }

    private static uint Times(string digits, uint none)
    {
        if (digits.Length == 0) return none;
        return uint.TryParse(digits, NumberStyles.None, CultureInfo.InvariantCulture, out var times) && times < Repeat.Unlimited
            ? times
            : throw new InvalidPatternException("the repetition number is too large");
    }

    private Part ReadSet()
    {
        var here = _reader.Place - 1;
        var negated = _reader.Match("^");
        var items = new List<ISetItem>();
        while (true)
        {
            var sign = Another();
            if (sign == "]" && items.Count > 0) break;
            var item = ReadSetItem(sign);
            if (!_reader.Match("-"))
            {
                items.Add(item);
                continue;
            }

            var last = Another();
            if (last == "]")
            {
                items.AddRange([item, new Literal('-')]);
                break;
            }

            if ((item, ReadSetItem(last)) is not (Literal from, Literal to) || to.Code < from.Code)
            {
                throw _reader.Error($"bad character range {sign}-{last}", CodePoints.Count(sign) + 1 + CodePoints.Count(last));
            }

            items.Add(new CodeRange(from.Code, to.Code));
        }

        var set = new CharacterSet([.. items.Distinct()], negated);
        return set.Items is not [Literal only] ? set : negated ? new NotLiteral(only.Code) : only;

        string Another() => _reader.Get() ?? throw _reader.Error("unterminated character set", _reader.Place - here);
    }

    private ISetItem ReadSetItem(string sign) =>
        sign[0] != '\\' ? new Literal(Code(sign))
        : CategoryOf(sign[1]) is { } category ? category
        : ReadCharacter(sign, inSet: true);

    private static int Code(string character) => character.Length == 2 ? char.ConvertToUtf32(character, 0) : character[0];

    private static Category? CategoryOf(char letter) => letter switch
    {
        'd' => new Category(CategoryKind.Digit, false),
        'D' => new Category(CategoryKind.Digit, true),
        's' => new Category(CategoryKind.Space, false),
        'S' => new Category(CategoryKind.Space, true),
        'w' => new Category(CategoryKind.Word, false),
        'W' => new Category(CategoryKind.Word, true),
        _ => null,
    };

    private Part ReadEscape(string sign)
    {
        if (CategoryOf(sign[1]) is { } category) return new CharacterSet([category], false);
        return sign[1] switch
        {
            'A' => new At(Place.BeginningOfText),
            'b' => new At(Place.Boundary),
            'B' => new At(Place.NoBoundary),
            'Z' => new At(Place.EndOfText),
            '0' => new Literal(Octal(sign + _reader.GetWhile(OctalDigits, 2))),
            >= '1' and <= '9' => ReadNumber(sign),
            _ => ReadCharacter(sign, inSet: false),
        };
    }

    private static int Octal(string escape) => Convert.ToInt32(escape[1..], 8);

    /// <summary>Three octal digits are a character, any other number is that of a group.</summary>
    private Part ReadNumber(string sign)
    {
        if (_reader.Next is [>= '0' and <= '9'])
        {
            sign += _reader.Get();
            if (sign.Skip(1).All(digit => digit <= '7') && _reader.Next is [>= '0' and <= '7'])
            {
                return OctalCharacter(sign + _reader.Get());
            }
        }

        var number = int.Parse(sign.AsSpan(1), CultureInfo.InvariantCulture);
        if (number >= _widths.Count) throw _reader.Error($"invalid group reference {number}", sign.Length - 1);
        return Reference(number, sign.Length);
    }

    private Literal OctalCharacter(string escape) => Octal(escape) is var code && code <= 255
        ? new Literal(code)
        : throw _reader.Error($"octal escape value {escape} outside of range 0-0o377", escape.Length);

    private BackReference Reference(int number, int before)
    {
        if (_widths[number] is null) throw _reader.Error("cannot refer to an open group", before);
        RefuseItsOwnLookBehind(number);
        return new BackReference(number);
    }

    private void RefuseItsOwnLookBehind(int number)
    {
        if (_groupsBeforeLookBehind is not { } groups) return;
        if (number >= _widths.Count || _widths[number] is null) throw _reader.Error("cannot refer to an open group");
        if (number >= groups) throw _reader.Error("cannot refer to group defined in the same lookbehind subpattern");
    }

    /// <summary>A character that is written with a backslash.</summary>
    private Literal ReadCharacter(string sign, bool inSet)
    {
        switch (sign[1])
        {
            case 'a': return new Literal('\a');
            case 'b': return new Literal('\b');
            case 'f': return new Literal('\f');
            case 'n': return new Literal('\n');
            case 'r': return new Literal('\r');
            case 't': return new Literal('\t');
            case 'v': return new Literal('\v');
            case 'x': return Hex(sign, 2);
            case 'u': return Hex(sign, 4);
            case 'U': return Hex(sign, 8);
            case >= '0' and <= '7' when inSet: return OctalCharacter(sign + _reader.GetWhile(OctalDigits, 2));
            case (>= '0' and <= '9') or (>= 'a' and <= 'z') or (>= 'A' and <= 'Z'): throw _reader.Error($"bad escape {sign}", 2);
            default: return new Literal(Code(sign[1..]));
        }
    }

    private Literal Hex(string sign, int digits)
    {
        var escape = sign + _reader.GetWhile(HexDigits, digits);
        if (escape.Length != digits + 2) throw _reader.Error($"incomplete escape {escape}", escape.Length);
        var code = Convert.ToUInt32(escape[2..], 16);
        return code <= 0x10FFFF ? new Literal((int)code) : throw _reader.Error($"bad escape {escape}", escape.Length);
    }
}
