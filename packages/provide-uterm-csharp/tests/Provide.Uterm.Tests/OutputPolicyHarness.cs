//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Redaction;

namespace Provide.Uterm.Tests;

/// <summary>An output policy that hides something from each of the roles it names.</summary>
internal sealed class RoleOutputPolicy(IReadOnlyDictionary<string, IReadOnlyList<RedactionRule>> rules) : IOutputPolicyGate
{
    /// <summary>Whom the policy was asked about, in order.</summary>
    public List<PolicyContext> Asked { get; } = [];

    /// <summary>Set to make the policy fail.</summary>
    public Exception? Fails { get; set; }

    /// <summary>The policy a row of the corpus was recorded under; null for none.</summary>
    public static RoleOutputPolicy? Of(JsonElement policy) => policy.ValueKind == JsonValueKind.Null
        ? null
        : new RoleOutputPolicy(policy.EnumerateObject().ToDictionary(
            role => role.Name,
            role => (IReadOnlyList<RedactionRule>)role.Value.EnumerateArray()
                .Select(r => new RedactionRule(r.GetProperty("pattern").GetString()!, r.GetProperty("replacement").GetString()!))
                .ToList()));

    /// <summary>Hides <c>SECRET-1</c> and its like from one role.</summary>
    public static RoleOutputPolicy Hiding(string role) =>
        new(new Dictionary<string, IReadOnlyList<RedactionRule>> { [role] = [new RedactionRule("SECRET-[0-9]+", "[hidden]")] });

    public Task<IReadOnlyList<RedactionRule>> GetRedactionRulesAsync(
        PolicyContext context, CancellationToken cancellationToken = default)
    {
        lock (Asked) Asked.Add(context);
        return Fails is null
            ? Task.FromResult(rules.GetValueOrDefault(context.Role ?? "") ?? [])
            : Task.FromException<IReadOnlyList<RedactionRule>>(Fails);
    }
}
