//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text.RegularExpressions;
using Provide.Uterm.Bridge;
using Field = System.Collections.Generic.IReadOnlyDictionary<string, object?>;

namespace Provide.Uterm.Detection;

/// <summary>Extract the latest fields in a prompt, including any validation errors.</summary>
internal static class PromptFields
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(1);

    internal static object? Read(string text, string type)
    {
        text = text.Trim();
        if (type == "bool") return text.ToLowerInvariant() switch
        {
            "true" or "yes" or "y" or "1" or "on" => true,
            "false" or "no" or "n" or "0" or "off" => false,
            _ => null,
        };
        if (type is not ("int" or "float")) return text;
        var number = text.Replace(",", "", StringComparison.Ordinal);
        for (var i = 0; i < number.Length; i++)
        {
            if (number[i] == '_' && (i == 0 || i + 1 == number.Length
                || !char.IsAsciiDigit(number[i - 1]) || !char.IsAsciiDigit(number[i + 1]))) return null;
        }
        number = number.Replace("_", "", StringComparison.Ordinal);
        if (type == "int")
            return long.TryParse(number, NumberStyles.Integer, CultureInfo.InvariantCulture, out var whole) ? whole : null;
        return number.ToLowerInvariant() switch
        {
            "inf" or "+inf" => double.PositiveInfinity,
            "-inf" => double.NegativeInfinity,
            _ => double.TryParse(number, NumberStyles.Float, CultureInfo.InvariantCulture, out var fraction) ? fraction : null,
        };
    }

    internal static Dictionary<string, object?>? Extract(string screen, object? config, bool validate = true)
    {
        Field[] fields = config switch
        {
            Field item => [item],
            IEnumerable<object?> items => [.. items.OfType<Field>()],
            _ => [],
        };
        Dictionary<string, object?> values = [];
        foreach (var field in fields)
        {
            var name = field.GetValueOrDefault("field");
            if (!PyValue.Truth(name) || field.GetValueOrDefault("regex") is not string { Length: > 0 } pattern) continue;
            var regex = new Regex(pattern, RegexOptions.Multiline | RegexOptions.IgnoreCase | RegexOptions.CultureInvariant, Timeout);
            Match? last = null;
            foreach (Match match in regex.Matches(screen)) last = match;
            if (last == null) continue;
            var raw = last.Groups.Count > 1 ? last.Groups[1].Value : last.Value;
            if (Read(raw, field.GetValueOrDefault("type") as string ?? "string") is { } value)
                values[PyValue.Text(name)] = value;
        }
        if (values.Count == 0) return null;
        if (!validate) return values;
        List<string> errors = [];
        foreach (var field in fields) Validate(field, values, errors);
        values["_validation"] = new Dictionary<string, object?> { ["valid"] = errors.Count == 0, ["errors"] = errors };
        return values;
    }

    private static void Validate(Field field, Field values, List<string> errors)
    {
        if (field.GetValueOrDefault("field") is not string name) return;
        if (!values.TryGetValue(name, out var value))
        {
            if (PyValue.Truth(field.GetValueOrDefault("required"))) errors.Add($"{name}: required but not found");
            return;
        }
        var expected = field.GetValueOrDefault("type") as string ?? "string";
        if (expected is not ("int" or "float" or "string")) return;
        var actual = value switch { double => "float", bool => "bool", long => "int", _ => "str" };
        if (actual != expected && (expected, actual) is not (("string", "str") or ("int", "bool")))
        {
            errors.Add($"{name}: expected {expected}, got {actual}");
            return;
        }
        if (field.GetValueOrDefault("validate") is not Field rules) return;
        if (value is string text)
        {
            if (rules.GetValueOrDefault("pattern") is string pattern
                && !Regex.IsMatch(text, @"\A(?:" + pattern + ")", RegexOptions.None, Timeout))
                errors.Add($"{name}: value '{text}' does not match pattern {pattern}");
            if (rules.GetValueOrDefault("allowed_values") is IEnumerable<object?> options && !options.Contains(text))
                errors.Add($"{name}: value '{text}' not in allowed values {PyValue.Text(options)}");
            return;
        }
        var number = Convert.ToDouble(value, CultureInfo.InvariantCulture);
        if (rules.GetValueOrDefault("min") is long or double && number < PyValue.Number(rules["min"], 0))
            errors.Add($"{name}: value {PyValue.Text(value)} below min {PyValue.Text(rules["min"])}");
        if (rules.GetValueOrDefault("max") is long or double && number > PyValue.Number(rules["max"], 0))
            errors.Add($"{name}: value {PyValue.Text(value)} exceeds max {PyValue.Text(rules["max"])}");
    }
}
