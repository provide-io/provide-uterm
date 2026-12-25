//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Text.RegularExpressions;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Bridge;

/// <summary>
/// A decoded JSON value read as Python's <c>str</c>, <c>bool</c>, <c>int</c> and
/// <c>float</c> read it, which is how the reference takes the fields of a worker's frame.
/// </summary>
internal static partial class PyValue
{
    /// <summary>The value as <c>str()</c> has it.</summary>
    public static string Text(object? value) => value as string ?? Shown(value);

    private static string Shown(object? value) => value switch
    {
        null => "None",
        string text => PyText.PyRepr(text),
        double number => CanonicalJson.PyFloatRepr(number),
        Dictionary<string, object?> map => $"{{{string.Join(", ", map.Select(one => $"{Shown(one.Key)}: {Shown(one.Value)}"))}}}",
        IEnumerable list => $"[{string.Join(", ", list.Cast<object?>().Select(Shown))}]",
        _ => Convert.ToString(value, CultureInfo.InvariantCulture)!,
    };

    /// <summary>Whether <c>bool()</c> makes it true: all but null, false, zero and what is empty.</summary>
    public static bool Truth(object? value) => value switch
    {
        null or false or 0L or 0.0 or "" or ICollection { Count: 0 } => false,
        _ => true,
    };

    /// <summary>
    /// The value as <c>int()</c> has it, or <paramref name="absent"/> where that cannot
    /// read it or it is less than <paramref name="least"/>. One past what
    /// <see langword="long"/> holds becomes the nearest it does.
    /// </summary>
    public static long Whole(object? value, long absent, long? least = null)
    {
        var whole = value switch
        {
            long number => number,
            bool flag => flag ? 1 : 0,
            double number when double.IsFinite(number) => (long)number,
            string text when WholeText().IsMatch(PyText.PyStrip(text)) => Digits(PyText.PyStrip(text)),
            _ => absent,
        };
        return whole < least ? absent : whole;
    }

    private static long Digits(string text)
    {
        // A digit of any script is one, as in Python.
        var digits = string.Concat(text.Where(c => c != '_').Select(
            c => char.IsDigit(c) ? CharUnicodeInfo.GetDecimalDigitValue(c).ToString(CultureInfo.InvariantCulture) : c.ToString()));
        return (long)BigInteger.Clamp(BigInteger.Parse(digits, CultureInfo.InvariantCulture), long.MinValue, long.MaxValue);
    }

    /// <summary>The finite number <c>float()</c> makes of the value, or <paramref name="absent"/> where it makes none.</summary>
    public static double Number(object? value, double absent) =>
        LaxValue.Number(value, out var number) is null && double.IsFinite(number) ? number : absent;

    [GeneratedRegex(@"^[+-]?\d+(?:_\d+)*\z")]
    private static partial Regex WholeText();
}
