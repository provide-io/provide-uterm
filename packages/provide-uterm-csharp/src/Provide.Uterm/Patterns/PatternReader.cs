//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Patterns;

/// <summary>Goes through a pattern sign by sign; port of Python's <c>re._parser.Tokenizer</c>.</summary>
/// <remarks>A sign is a character, or a backslash with the character behind it. Places count characters, not their halves.</remarks>
internal sealed class PatternReader
{
    private readonly List<string> _characters = [];
    private int _index;

    public PatternReader(string pattern)
    {
        for (var i = 0; i < pattern.Length; i++)
        {
            var width = char.IsSurrogatePair(pattern, i) ? 2 : 1;
            _characters.Add(pattern.Substring(i, width));
            i += width - 1;
        }

        Advance();
    }

    /// <summary>The next sign, or null at the end.</summary>
    public string? Next { get; private set; }

    /// <summary>Where <see cref="Next"/> is.</summary>
    public int Place => _index - CodePoints.Count(Next ?? "");

    public bool Match(string sign)
    {
        if (Next != sign) return false;
        Advance();
        return true;
    }

    public string? Get()
    {
        var sign = Next;
        Advance();
        return sign;
    }

    public void Seek(int index)
    {
        _index = index;
        Advance();
    }

    /// <summary>The next signs as long as they are among <paramref name="wanted"/>, at most <paramref name="most"/>.</summary>
    public string GetWhile(string wanted, int most = int.MaxValue)
    {
        var got = new StringBuilder();
        while (got.Length < most && Next is { Length: 1 } sign && wanted.Contains(sign, StringComparison.Ordinal))
        {
            got.Append(sign);
            Advance();
        }

        return got.ToString();
    }

    /// <summary>What a name is up to its end.</summary>
    public string GetName(string end)
    {
        const string name = "group name";
        var got = new StringBuilder();
        while (true)
        {
            var sign = Get();
            if (sign is null && got.Length == 0) throw Error("missing " + name);
            if (sign is null) throw Error($"missing {end}, unterminated name", CodePoints.Count(got.ToString()));
            if (sign == end && got.Length == 0) throw Error("missing " + name, 1);
            if (sign == end) return got.ToString();
            got.Append(sign);
        }
    }

    /// <summary>What is wrong at a place before the one that is next.</summary>
    public InvalidPatternException Error(string message, int before = 0) => ErrorAt(message, Place - before);

    public InvalidPatternException ErrorAt(string message, int place)
    {
        var said = string.Create(CultureInfo.InvariantCulture, $"{message} at position {place}");
        if (!_characters.Contains("\n")) return new(said);
        var line = _characters.Take(place).Count(character => character == "\n") + 1;
        var column = place - (place == 0 ? -1 : _characters.LastIndexOf("\n", place - 1));
        return new(string.Create(CultureInfo.InvariantCulture, $"{said} (line {line}, column {column})"));
    }

    private void Advance()
    {
        if (_index >= _characters.Count)
        {
            Next = null;
            return;
        }

        Next = _characters[_index];
        if (Next == "\\")
        {
            if (_index + 1 >= _characters.Count) throw ErrorAt("bad escape (end of pattern)", _characters.Count - 1);
            Next += _characters[++_index];
        }

        _index++;
    }
}
