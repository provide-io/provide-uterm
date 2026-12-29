//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Bridge;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Connectors;

/// <summary>
/// Reading a session's <c>connector_config</c>, whose values come from JSON or TOML. What a
/// connector cannot use is refused: a mistyped key must not go unnoticed.
/// </summary>
internal static class ConnectorConfig
{
    internal static void RefuseUnknown(IReadOnlyDictionary<string, object?> config, IReadOnlyCollection<string> known, string saying)
    {
        var unknown = config.Keys.Except(known).Order(StringComparer.Ordinal).Select(PyText.PyRepr).ToList();
        if (unknown.Count > 0) throw new ArgumentException($"{saying}[{string.Join(", ", unknown)}]");
    }

    /// <summary>The value as text; an absent one is <paramref name="absent"/>.</summary>
    internal static string Text(IReadOnlyDictionary<string, object?> config, string key, string absent) =>
        config.TryGetValue(key, out var value) ? PyValue.Text(value) : absent;

    /// <summary>Whether the value says yes, as the reference takes it: by truth, for a file may say 1.</summary>
    internal static bool IsSet(IReadOnlyDictionary<string, object?> config, string key) =>
        PyValue.Truth(Wide(config.GetValueOrDefault(key)));

    /// <summary>The value as a whole number, which a file may also write as a text.</summary>
    internal static int Whole(IReadOnlyDictionary<string, object?> config, string key, int absent)
    {
        if (!config.TryGetValue(key, out var value)) return absent;
        var whole = PyValue.Whole(Wide(value), long.MinValue);
        return whole is >= int.MinValue and <= int.MaxValue
            ? (int)whole
            : throw new ArgumentException($"invalid literal for int() with base 10: {PyText.PyRepr(PyValue.Text(value))}");
    }

    /// <summary>A whole number of JSON is an <see langword="int"/> here.</summary>
    private static object? Wide(object? value) => value is int number ? (long)number : value;
}
