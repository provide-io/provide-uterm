//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Numerics;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Http;

namespace Provide.Uterm.Server;

/// <summary>What a request body or query may hold, and the 422 for what no handler can use.</summary>
public sealed partial class UtermServer
{
    private static async Task<Dictionary<string, JsonElement>> ReadJson(HttpContext ctx) =>
        await ReadJsonObject(ctx).ConfigureAwait(false) ?? new Dictionary<string, JsonElement>();

    /// <summary>The request body, or null when it is not a JSON object.</summary>
    private static async Task<Dictionary<string, JsonElement>?> ReadJsonObject(HttpContext ctx)
    {
        try
        {
            return await JsonSerializer.DeserializeAsync<Dictionary<string, JsonElement>>(ctx.Request.Body)
                .ConfigureAwait(false);
        }
        catch
        {
            return null;
        }
    }

    private static string Str(Dictionary<string, JsonElement> body, string key, string dflt = "")
    {
        if (!body.TryGetValue(key, out var el)) return dflt;
        return el.ValueKind == JsonValueKind.String ? el.GetString() ?? dflt : el.ToString();
    }

    private static int Int(Dictionary<string, JsonElement> body, string key, int dflt)
    {
        if (!body.TryGetValue(key, out var el)) return dflt;
        return el.ValueKind switch
        {
            JsonValueKind.Number when el.TryGetInt32(out var i) => i,
            JsonValueKind.String when int.TryParse(el.GetString(), out var s) => s,
            _ => dflt,
        };
    }

    /// <summary>
    /// Read an optional whole-number field as the reference's <c>int()</c> does: a
    /// fraction is cut off, and text may hold one. Null when absent or
    /// <c>null</c>; anything else unreadable is the returned refusal. A number an
    /// <see cref="int"/> cannot hold becomes the nearest one it can.
    /// </summary>
    private static (int? Value, IResult? Refusal) WholeNumber(Dictionary<string, JsonElement> body, string key)
    {
        if (!body.TryGetValue(key, out var el) || el.ValueKind == JsonValueKind.Null)
        {
            return (null, null);
        }

        double? number = el.ValueKind switch
        {
            JsonValueKind.Number => el.GetDouble(),
            JsonValueKind.String => WholeNumberText(el.GetString()!),
            _ => null,
        };
        return number is { } n && double.IsFinite(n)
            ? ((int)Math.Clamp(n, int.MinValue, int.MaxValue), null)
            : (null, DetailError(422, key + " must be a whole number"));
    }

    /// <summary>As many digits as the reference's <c>int()</c> reads.</summary>
    private const int MaxNumberText = 4300;

    /// <summary>Decimal digits in any script, with a sign and single underscores between digits.</summary>
    private static double? WholeNumberText(string text)
    {
        if (text.Length > MaxNumberText) return null;
        var digits = text.Trim();
        var negative = digits.StartsWith('-');
        if (negative || digits.StartsWith('+')) digits = digits[1..];
        var value = BigInteger.Zero;
        var afterDigit = false;
        foreach (var rune in digits.EnumerateRunes())
        {
            var digit = Rune.GetUnicodeCategory(rune) == UnicodeCategory.DecimalDigitNumber
                ? (int)Rune.GetNumericValue(rune)
                : -1;
            if (digit < 0 && !(afterDigit && rune.Value == '_')) return null;
            if (digit >= 0) value = (value * 10) + digit;
            afterDigit = digit >= 0;
        }

        // Only what an int can hold matters, and Clamp turns the rest into that.
        return !afterDigit ? null : (double)BigInteger.Min(value, int.MaxValue + 1L) * (negative ? -1 : 1);
    }

    /// <summary>The refusal of an event pattern no watch can use, or null when it can.</summary>
    private static IResult? PatternRefusal(string? pattern)
    {
        try
        {
            Hub.WatchPattern.Compile(pattern, Hub.WatchPattern.DefaultMaxLength);
            return null;
        }
        catch (ArgumentException)
        {
            return DetailError(422, "pattern is not a valid regex");
        }
    }

    private static IResult? ChoiceRefusal(string value, string first, string second) =>
        value == first || value == second ? null : DetailError(422, $"Input should be '{first}' or '{second}'");

    private static IResult NotAnObject() => DetailError(422, "request body must be a JSON object");

    /// <summary>What the reference counts as no value given: null, false, zero, or nothing in it.</summary>
    private static bool IsFalsy(JsonElement el) => el.ValueKind switch
    {
        JsonValueKind.Null or JsonValueKind.False => true,
        JsonValueKind.Number => el.GetDouble() == 0,
        JsonValueKind.String => el.GetString()!.Length == 0,
        JsonValueKind.Array => el.GetArrayLength() == 0,
        JsonValueKind.Object => el.GetPropertyCount() == 0,
        _ => false,
    };

    /// <summary>
    /// The connector config in a quick-connect body: every field that is not the
    /// session's own, and those of a nested <c>connector_config</c>, as given.
    /// </summary>
    private static Dictionary<string, object?> ConnectorConfigFrom(Dictionary<string, JsonElement> body)
    {
        var config = new Dictionary<string, object?>(StringComparer.Ordinal);
        foreach (var (key, value) in body)
        {
            if (key == "connector_config" && value.ValueKind == JsonValueKind.Object)
            {
                foreach (var field in value.EnumerateObject())
                {
                    config[field.Name] = ConfigValue(field.Value);
                }
            }
            else if (key is not ("connector_type" or "display_name" or "input_mode" or "tags" or "auto_start"
                or "visibility" or "owner" or "recording_enabled" or "ephemeral"))
            {
                config[key] = ConfigValue(value);
            }
        }

        return config;
    }

    /// <summary>The fields of an object; of one given twice, the last.</summary>
    private static Dictionary<string, JsonElement> Fields(JsonElement value)
    {
        var fields = new Dictionary<string, JsonElement>(StringComparer.Ordinal);
        foreach (var field in value.EnumerateObject())
        {
            fields[field.Name] = field.Value;
        }

        return fields;
    }

    private static object? ConfigValue(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.String => value.GetString(),
        JsonValueKind.Number => value.TryGetInt32(out var i) ? i : value.GetDouble(),
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        JsonValueKind.Null => null,
        JsonValueKind.Array => value.EnumerateArray().Select(ConfigValue).ToList(),
        _ => Fields(value).ToDictionary(f => f.Key, f => ConfigValue(f.Value), StringComparer.Ordinal),
    };
}
