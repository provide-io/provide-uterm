//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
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
}
