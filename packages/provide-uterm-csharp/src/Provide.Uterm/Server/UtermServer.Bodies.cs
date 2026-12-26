//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Numerics;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Http;
using Microsoft.Net.Http.Headers;
using Provide.Uterm.Hub;
using Provide.Uterm.Patterns;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>What a request body or query may hold, and the 422 for what no handler can use.</summary>
public sealed partial class UtermServer
{
    /// <summary>
    /// The request body, or the refusal of what is none: a body that cannot be read is not
    /// an empty one, and one that is not sent as JSON is not read.
    /// </summary>
    /// <param name="mayBeMissing">Whether no body, or a null, stands for an object without fields.</param>
    /// <param name="otherwise">What a route with words of its own answers to what is no JSON object.</param>
    private static async Task<(Dictionary<string, JsonElement> Body, IResult? Refusal)> ReadBody(
        HttpContext ctx, bool mayBeMissing = false, Func<IResult>? otherwise = null)
    {
        otherwise ??= NotAnObject;
        var text = await ReadBodyText(ctx).ConfigureAwait(false);
        if (mayBeMissing && (text is "" || (IsSentAsJson(ctx) && text?.Trim() == "null"))) return ([], null);
        if (!IsSentAsJson(ctx)) return ([], otherwise());
        if (text is null) return ([], NoText());
        return JsonObject(text) is { } body ? (body, null) : ([], otherwise());
    }

    private static bool IsSentAsJson(HttpContext ctx) =>
        MediaTypeHeaderValue.TryParse(ctx.Request.ContentType, out var type)
        && type.Type.Equals("application", StringComparison.OrdinalIgnoreCase)
        && (type.SubType.Equals("json", StringComparison.OrdinalIgnoreCase) || type.Suffix.Equals("json", StringComparison.OrdinalIgnoreCase));

    /// <summary>The request body, or null when it is not UTF-8.</summary>
    private static async Task<string?> ReadBodyText(HttpContext ctx)
    {
        try
        {
            using var reader = new StreamReader(ctx.Request.Body, StrictUtf8);
            return await reader.ReadToEndAsync(ctx.RequestAborted).ConfigureAwait(false);
        }
        catch (DecoderFallbackException)
        {
            return null;
        }
    }

    private static Dictionary<string, JsonElement>? JsonObject(string text)
    {
        foreach (var read in new[] { text, WithNonFiniteNumbers(text) })
        {
            try
            {
                return JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(read);
            }
            catch (JsonException)
            {
                // Not JSON, or only in the reference's eyes.
            }
        }

        return null;
    }

    private static readonly UTF8Encoding StrictUtf8 = new(false, throwOnInvalidBytes: true);

    /// <summary>
    /// The reference's parser reads <c>NaN</c> and <c>Infinity</c>, which are not
    /// JSON. Written as a number past the largest double, they reach the check of
    /// the field that holds them, and no such check takes one.
    /// </summary>
    private static string WithNonFiniteNumbers(string text) =>
        NonFiniteNumber().Replace(text, match => match.Value[0] == '"' ? match.Value : "1e999");

    [GeneratedRegex(@"""(?>(?:[^""\\]|\\.)*)""?|NaN|-?Infinity", RegexOptions.Singleline)]
    private static partial Regex NonFiniteNumber();

    private static string Str(Dictionary<string, JsonElement> body, string key, string dflt = "")
    {
        if (!body.TryGetValue(key, out var el)) return dflt;
        return el.ValueKind == JsonValueKind.String ? el.GetString() ?? dflt : el.ToString();
    }

    /// <summary>
    /// Read an optional whole-number field as the reference's <c>int()</c> does: a
    /// fraction is cut off, and text may hold one. Null when absent or
    /// <c>null</c>; anything else unreadable is the returned refusal. A number an
    /// <see cref="int"/> cannot hold becomes the nearest one it can.
    /// </summary>
    private static (int? Value, IResult? Refusal) WholeNumber(
        Dictionary<string, JsonElement> body, string key, int maxBits = int.MaxValue)
    {
        if (!body.TryGetValue(key, out var el) || el.ValueKind == JsonValueKind.Null)
        {
            return (null, null);
        }

        BigInteger? number = el.ValueKind switch
        {
            JsonValueKind.Number when el.TryGetInt64(out var exact) => exact,
            JsonValueKind.Number when double.IsFinite(el.GetDouble()) => new BigInteger(el.GetDouble()),
            JsonValueKind.String => WholeNumberText(el.GetString()!),
            _ => null,
        };
        return number is { } n && BigInteger.Abs(n).GetBitLength() <= maxBits
            ? ((int)BigInteger.Clamp(n, int.MinValue, int.MaxValue), null)
            : (null, DetailError(422, key + " must be a whole number"));
    }

    /// <summary>The longest a fan-out may wait for a member, in milliseconds.</summary>
    private const int LongestWaitMs = 600_000;

    /// <summary>Read an optional duration, at most <see cref="LongestWaitMs"/>.</summary>
    private static (int? Value, IResult? Refusal) Milliseconds(Dictionary<string, JsonElement> body, string key)
    {
        var (value, refusal) = WholeNumber(body, key, maxBits: 63);
        return value is < 0 or > LongestWaitMs
            ? (null, DetailError(422, $"{key} must be a whole number from 0 to {LongestWaitMs}"))
            : (value, refusal);
    }

    /// <summary>Read an optional number from 0 to 1.</summary>
    private static (double? Value, IResult? Refusal) Fraction(Dictionary<string, JsonElement> body, string key)
    {
        var (value, refusal) = FiniteNumber(body, key);
        return value is < 0 or > 1 ? (null, DetailError(422, key + " must be a number from 0 to 1")) : (value, refusal);
    }

    /// <summary>The refusal of a field that holds anything but text, or more than <paramref name="longest"/> characters; or null.</summary>
    private static IResult? TextRefusal(Dictionary<string, JsonElement> body, string key, int longest = int.MaxValue)
    {
        if (!body.TryGetValue(key, out var el)) return null;
        if (el.ValueKind != JsonValueKind.String) return DetailError(422, key + " must be a string");
        return CodePoints.Count(el.GetString()!) > longest
            ? DetailError(422, $"{key} must be a string of at most {longest} characters")
            : null;
    }

    /// <summary>The refusal of a field that has to name somebody or something and does not, or is longer than that; or null.</summary>
    private static IResult? NameRefusal(Dictionary<string, JsonElement> body, string key, int longest) =>
        TextRefusal(body, key, longest) ?? (Str(body, key).Length == 0 ? Missing(key) : null);

    private static IResult Missing(string key) => DetailError(422, key + " is required");

    /// <summary>Read an optional text field of at most <paramref name="max"/> characters. Null when absent or <c>null</c>.</summary>
    private static (string? Value, IResult? Refusal) OptionalText(Dictionary<string, JsonElement> body, string key, int max)
    {
        if (!body.TryGetValue(key, out var el) || el.ValueKind == JsonValueKind.Null) return (null, null);
        if (el.ValueKind != JsonValueKind.String) return (null, DetailError(422, key + " must be a string"));
        var text = el.GetString()!;
        return CodePoints.Count(text) > max ? (null, TooLong(key, max)) : (text, null);
    }

    private static IResult TooLong(string key, int max) => DetailError(422, $"{key} should have at most {max} characters");

    /// <summary>
    /// Read a whole number of a request model. One out of its range is refused, not brought
    /// into it: whoever asked for it would not know what he got.
    /// </summary>
    private static (int Value, IResult? Refusal) WholeNumberWithin(
        Dictionary<string, JsonElement> body, string key, int dflt, int min, int max) =>
        body.TryGetValue(key, out var el) ? Within(key, ConfigValue(el), min, max) : (dflt, null);

    /// <summary>As <see cref="WholeNumberWithin"/>, for a number in the query of a request; of one given twice, the last.</summary>
    private static (int Value, IResult? Refusal) QueryWithin(HttpContext ctx, string key, int dflt, int min, int max = int.MaxValue) =>
        ctx.Request.Query.TryGetValue(key, out var written) ? Within(key, written[^1], min, max) : (dflt, null);

    private static (int Value, IResult? Refusal) Within(string key, object? given, int min, int max)
    {
        if (LaxValue.Whole(given, out var whole) is null && whole >= min && whole <= max) return ((int)whole, null);
        var range = max == int.MaxValue ? $"of at least {min}" : $"from {min} to {max}";
        return (0, DetailError(422, $"{key} must be a whole number {range}"));
    }

    /// <summary>A text in the query of a request, of at most <paramref name="max"/> characters. Null when absent.</summary>
    private static (string? Value, IResult? Refusal) QueryText(HttpContext ctx, string key, int max = int.MaxValue)
    {
        var text = ctx.Request.Query.TryGetValue(key, out var written) ? written[^1] : null;
        return text is not null && CodePoints.Count(text) > max ? (null, TooLong(key, max)) : (text, null);
    }

    /// <summary>A yes or no in the query of a request; no when absent.</summary>
    private static (bool Value, IResult? Refusal) QueryFlag(HttpContext ctx, string key)
    {
        if (!ctx.Request.Query.TryGetValue(key, out var written)) return (false, null);
        return LaxValue.Flag(written[^1], out var flag) is null ? (flag, null) : (false, DetailError(422, $"{key} must be true or false"));
    }

    /// <summary>The kinds of event a request names in its query, and the pattern: null for all of them.</summary>
    private static (string[]? Types, string? Pattern, IResult? Refusal) EventsAskedFor(HttpContext ctx)
    {
        var (types, badTypes) = QueryText(ctx, "event_types", max: 500);
        var (pattern, badPattern) = QueryText(ctx, "pattern", max: 200);
        return (
            string.IsNullOrWhiteSpace(types) ? null : types.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries),
            pattern,
            badTypes ?? badPattern ?? PatternRefusal(pattern));
    }

    /// <summary>
    /// Read an optional number field as the reference's <c>float()</c> does, which
    /// takes text too. Null when absent or <c>null</c>; one that is not finite is
    /// the returned refusal.
    /// </summary>
    private static (double? Value, IResult? Refusal) FiniteNumber(Dictionary<string, JsonElement> body, string key)
    {
        if (!body.TryGetValue(key, out var el) || el.ValueKind == JsonValueKind.Null)
        {
            return (null, null);
        }

        double? number = el.ValueKind switch
        {
            JsonValueKind.Number => el.GetDouble(),
            JsonValueKind.String when double.TryParse(
                FloatText(el.GetString()!), NumberStyles.Float, CultureInfo.InvariantCulture, out var parsed) => parsed,
            _ => null,
        };
        return number is { } n && double.IsFinite(n) ? (n, null) : (null, DetailError(422, key + " must be a finite number"));
    }

    private static readonly string[] LifecycleStates =
    [
        SessionLifecycleState.Error, SessionLifecycleState.Running, SessionLifecycleState.Starting, SessionLifecycleState.Stopped,
    ];

    /// <summary>
    /// Read the filter of a bulk delete. One that is not all understood is refused: passing
    /// over a field would delete more than was asked for. An empty one is every session.
    /// </summary>
    private static (Dictionary<string, JsonElement> Filter, IResult? Refusal) BulkDeleteFilter(Dictionary<string, JsonElement> body)
    {
        if (!body.TryGetValue("filter", out var el) || el.ValueKind != JsonValueKind.Object)
        {
            return ([], DetailError(422, "filter must be an object"));
        }

        var filter = Fields(el);
        var refusal = body.Count > 1 ? "nothing but filter may be given"
            : filter.Keys.Any(key => key is not ("state" or "older_than_s")) ? "sessions can only be filtered by state and older_than_s"
            : filter.TryGetValue("state", out var state) && !(state.ValueKind == JsonValueKind.String && LifecycleStates.Contains(state.GetString()))
                ? "state must be one of " + string.Join(", ", LifecycleStates)
            : filter.TryGetValue("older_than_s", out var age) && age.ValueKind == JsonValueKind.Null ? "older_than_s must be a finite number"
            : null;
        return (filter, refusal is null ? null : DetailError(422, refusal));
    }

    /// <summary>Text as <c>float()</c> reads it: digits of any script, single underscores between them.</summary>
    private static string FloatText(string text) => string.Concat(
        UnderscoreInNumber().Replace(text.Trim(), "").EnumerateRunes().Select(rune =>
            Rune.GetUnicodeCategory(rune) == UnicodeCategory.DecimalDigitNumber
                ? Rune.GetNumericValue(rune).ToString(CultureInfo.InvariantCulture)
                : rune.ToString()));

    [GeneratedRegex(@"(?<=\d)_(?=\d)")]
    private static partial Regex UnderscoreInNumber();

    /// <summary>Which field of a session body has a type no session can hold, or null.</summary>
    private static IResult? SessionFieldRefusal(Dictionary<string, JsonElement> body)
    {
        if (body.TryGetValue("connector_config", out var config) && config.ValueKind != JsonValueKind.Object)
        {
            return DetailError(422, "connector_config must be an object");
        }

        return StringListRefusal(body, "tags")
            ?? TextRefusal("input_mode", "'open' or 'hijack'")
            ?? TextRefusal("visibility", "'public', 'operator', or 'private'");

        IResult? TextRefusal(string key, string values) =>
            body.TryGetValue(key, out var el) && el.ValueKind != JsonValueKind.String
                ? DetailError(422, $"{key} must be {values}")
                : null;
    }

    private static IResult? StringListRefusal(Dictionary<string, JsonElement> body, string key) =>
        !body.TryGetValue(key, out var el)
        || (el.ValueKind == JsonValueKind.Array && el.EnumerateArray().All(item => item.ValueKind == JsonValueKind.String))
            ? null
            : DetailError(422, key + " must be a list of strings");

    /// <summary>As many digits as the reference's <c>int()</c> reads.</summary>
    private const int MaxNumberText = 4300;

    /// <summary>Decimal digits in any script, with a sign and single underscores between digits.</summary>
    private static BigInteger? WholeNumberText(string text)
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

        return !afterDigit ? null : negative ? -value : value;
    }

    /// <summary>The refusal of an event pattern no watch can use, or null when it can.</summary>
    private static IResult? PatternRefusal(string? pattern)
    {
        try
        {
            if (pattern is not null) BoundedPattern.Read(pattern, BoundedPattern.DefaultMaxLength);
            return null;
        }
        catch (ArgumentException error)
        {
            return DetailError(422, "invalid pattern: " + error.Message);
        }
    }

    private static IResult? ChoiceRefusal(string value, params string[] choices) =>
        SettingKind.Choice(choices).Read(value).Problem is { } problem ? DetailError(422, problem) : null;

    private static IResult NoText() => DetailError(400, "There was an error parsing the body");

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

    /// <summary>A whole number as one: the branches of one conditional would all become a double.</summary>
    private static object Number(JsonElement value)
    {
        if (value.TryGetInt32(out var small)) return small;
        return value.TryGetInt64(out var large) ? (object)large : value.GetDouble();
    }

    internal static object? ConfigValue(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.String => value.GetString(),
        JsonValueKind.Number => Number(value),
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        JsonValueKind.Null => null,
        JsonValueKind.Array => value.EnumerateArray().Select(ConfigValue).ToList(),
        _ => Fields(value).ToDictionary(f => f.Key, f => ConfigValue(f.Value), StringComparer.Ordinal),
    };
}
