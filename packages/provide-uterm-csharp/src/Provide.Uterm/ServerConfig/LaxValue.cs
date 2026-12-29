//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Numerics;
using System.Text.RegularExpressions;

namespace Provide.Uterm.ServerConfig;

/// <summary>
/// A value from a configuration or a request, read as the kind a field has. Pydantic's
/// lax mode, which the reference's models use: <c>"yes"</c> is true, <c>"5"</c> is five
/// and <c>5</c> is no text. Each returns what is wrong with a value it cannot read, in
/// Pydantic's words and without the value.
/// </summary>
internal static partial class LaxValue
{
    /// <summary>A longer one would take its time to read.</summary>
    private const int LongestNumber = 4300;

    public static string? Text(object? value, out string text)
    {
        text = value as string ?? "";
        return value is string ? null : "Input should be a valid string";
    }

    public static string? Flag(object? value, out bool flag)
    {
        const string type = "Input should be a valid boolean";
        const string parsing = type + ", unable to interpret input";
        var number = value switch
        {
            int or long => Convert.ToInt64(value, CultureInfo.InvariantCulture),
            double and (0 or 1 or 2) => (long)(double)value,
            _ => (long?)null,
        };
        flag = value is true || number == 1
            || value is string yes && yes.ToLowerInvariant() is "1" or "true" or "t" or "yes" or "y" or "on";
        if (flag || value is false || number == 0) return null;
        return value switch
        {
            string text => text.ToLowerInvariant() is "0" or "false" or "f" or "no" or "n" or "off" ? null : parsing,
            _ => number is null ? type : parsing,
        };
    }

    /// <summary>A whole number; one past what <see langword="long"/> holds becomes the nearest it does.</summary>
    public static string? Whole(object? value, out long whole)
    {
        const string type = "Input should be a valid integer";
        whole = 0;
        switch (value)
        {
            case bool flag:
                whole = flag ? 1 : 0;
                return null;
            case int or long:
                whole = Convert.ToInt64(value, CultureInfo.InvariantCulture);
                return null;
            case double number:
                if (!double.IsFinite(number)) return "Input should be a finite number";
                if (number != Math.Truncate(number)) return type + ", got a number with a fractional part";
                whole = (long)number;
                return null;
            case string { Length: > LongestNumber }:
                return "Unable to parse input string as an integer, exceeded maximum size";
            case string text:
                if (!WholeText().IsMatch(text.Trim())) return type + ", unable to parse string as an integer";
                var digits = text.Trim().Replace("_", "", StringComparison.Ordinal).Split('.')[0];
                whole = (long)BigInteger.Clamp(
                    BigInteger.Parse(digits, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture), long.MinValue, long.MaxValue);
                return null;
            default:
                return type;
        }
    }

    public static string? Number(object? value, out double number)
    {
        const string type = "Input should be a valid number";
        number = 0;
        switch (value)
        {
            case bool flag:
                number = flag ? 1 : 0;
                return null;
            case int or long or double:
                number = Convert.ToDouble(value, CultureInfo.InvariantCulture);
                return null;
            case string text:
                var written = text.Trim().ToLowerInvariant();
                if (!NumberText().IsMatch(written)) return type + ", unable to parse string as a number";
                number = written.TrimStart('+', '-') switch
                {
                    "inf" or "infinity" => written[0] == '-' ? double.NegativeInfinity : double.PositiveInfinity,
                    "nan" => double.NaN,
                    _ => double.Parse(written.Replace("_", "", StringComparison.Ordinal), NumberStyles.Float, CultureInfo.InvariantCulture),
                };
                return null;
            default:
                return type;
        }
    }

    [GeneratedRegex(@"^[+-]?[0-9]+(?:_[0-9]+)*(?:\.0+)?\z")]
    private static partial Regex WholeText();

    [GeneratedRegex(@"^[+-]?(?:inf|infinity|nan|(?:[0-9]+(?:_[0-9]+)*\.?[0-9]*|\.[0-9]+)(?:e[+-]?[0-9]+)?)\z")]
    private static partial Regex NumberText();
}
