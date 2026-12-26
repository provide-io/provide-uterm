//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Provide.Uterm.Screen;

namespace Provide.Uterm.ServerAuth;

/// <summary>What the id of a tenant may be.</summary>
internal static class TenantIds
{
    /// <summary>As the reference has it; its <c>$</c> stands for the very end too, since the id is trimmed.</summary>
    internal const string Pattern = "^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$";

    private static readonly Regex Valid = new(Pattern, RegexOptions.Compiled);

    /// <summary>The trimmed id, or null when there is none or it cannot be one.</summary>
    internal static string? Canonical(string? tenantId) => tenantId?.Trim() is { } id && Valid.IsMatch(id) ? id : null;

    /// <summary>The tenant that a setting names, null when it names none.</summary>
    /// <exception cref="ArgumentException">It names one that cannot be.</exception>
    internal static string? Configured(string tenantId) =>
        string.IsNullOrWhiteSpace(tenantId) || Canonical(tenantId) is not null
            ? Canonical(tenantId)
            : throw new ArgumentException($"tenant_id must match {Pattern}, got: {PyText.PyRepr(tenantId)}");
}
