//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Hub;
using Provide.Uterm.Redaction;

namespace Provide.Uterm.Server;

/// <summary>What the policy gates that ask an <see cref="OperatorWebhook"/> have in common.</summary>
/// <remarks>
/// An answer that did not arrive, is not a 200, is not signed by the holder of
/// the secret, or does not say what it must is no answer: the gate then denies.
/// </remarks>
internal static class GovernanceAnswers
{
    private static readonly PolicyDecision Denied = new() { Action = PolicyActions.Deny };

    /// <summary>
    /// Takes secrets out of what is sent. The webhook is an external endpoint and
    /// must never receive passwords or keys verbatim.
    /// </summary>
    public static StreamRedactor Redactor { get; } = new(RedactionDefaults.DefaultRules());

    /// <summary>Ask, and read the answer with <paramref name="read"/>, which returns null for one it cannot use.</summary>
    public static async Task<T?> AskAsync<T>(
        OperatorWebhook webhook,
        Dictionary<string, object?> question,
        Func<JsonElement, T?> read,
        CancellationToken cancellationToken)
        where T : class =>
        await AskEncodedAsync(webhook, JsonSerializer.SerializeToUtf8Bytes(question), read, cancellationToken).ConfigureAwait(false);

    internal static async Task<T?> AskEncodedAsync<T>(
        OperatorWebhook webhook, byte[] body, Func<JsonElement, T?> read, CancellationToken cancellationToken)
        where T : class
    {
        if (await webhook.PostAsync(body, cancellationToken).ConfigureAwait(false) is not { } answer)
        {
            return null;
        }

        try
        {
            using var document = JsonDocument.Parse(answer);
            return document.RootElement.ValueKind == JsonValueKind.Object ? read(document.RootElement) : null;
        }
        catch (JsonException)
        {
            return null;
        }
    }

    public static async Task<PolicyDecision> DecideAsync(
        OperatorWebhook webhook,
        Dictionary<string, object?> question,
        Func<JsonElement, PolicyDecision?> read,
        CancellationToken cancellationToken) =>
        await AskAsync(webhook, question, read, cancellationToken).ConfigureAwait(false) ?? Denied;

    public static Dictionary<string, object?> Question(PolicyContext context) => new()
    {
        ["worker_id"] = context.WorkerId,
        ["client_id"] = context.ClientId,
        ["tenant_id"] = context.TenantId,
        ["session_tenant_id"] = context.SessionTenantId,
        ["role"] = context.Role,
        ["metadata"] = context.Metadata,
    };

    /// <summary>The decision an answer spells out, or null unless every field of it is well formed.</summary>
    public static PolicyDecision? Decision(JsonElement answer)
    {
        if (!answer.TryGetProperty("action", out var given)
            || Text(given) is not { } action
            || action is not (PolicyActions.Allow or PolicyActions.Deny or PolicyActions.Hold)
            || !OptionalText(answer, "request_id", out var requestId)
            || !OptionalText(answer, "reason", out var reason))
        {
            return null;
        }

        var timeout = new PolicyDecision().TimeoutS;
        if (answer.TryGetProperty("timeout_s", out var seconds)
            && !(seconds.ValueKind == JsonValueKind.Number && seconds.TryGetInt32(out timeout)))
        {
            return null;
        }

        return new PolicyDecision { Action = action, RequestId = requestId, Reason = reason, TimeoutS = timeout };
    }

    public static string? Text(JsonElement value) =>
        value.ValueKind == JsonValueKind.String ? value.GetString() : null;

    private static bool OptionalText(JsonElement answer, string key, out string? text)
    {
        var given = answer.TryGetProperty(key, out var value) && value.ValueKind != JsonValueKind.Null;
        text = given ? Text(value) : null;
        return !given || text is not null;
    }
}

/// <summary>Asks a webhook about input. Port of <c>ext.WebhookPolicyGate</c>.</summary>
public sealed class WebhookPolicyGate(OperatorWebhook webhook) : IInputPolicyGate
{
    public Task<PolicyDecision> InterceptInputAsync(
        string data, PolicyContext context, CancellationToken cancellationToken = default)
    {
        var question = GovernanceAnswers.Question(context);
        question["action"] = context.Action;
        question["data"] = GovernanceAnswers.Redactor.Redact(data);
        return GovernanceAnswers.DecideAsync(webhook, question, Read, cancellationToken);
    }

    /// <summary>An answer without an action may say <c>allow</c>, which only the literal true does.</summary>
    private static PolicyDecision? Read(JsonElement answer) =>
        answer.TryGetProperty("action", out _)
            ? GovernanceAnswers.Decision(answer)
            : answer.TryGetProperty("allow", out var allow) && allow.ValueKind == JsonValueKind.True
                ? PolicyDecision.Allow()
                : null;
}

/// <summary>Asks a webhook about a fan-out. Port of <c>ext.WebhookFanOutPolicyGate</c>.</summary>
public sealed class WebhookFanoutPolicyGate(OperatorWebhook webhook) : IFanoutPolicyGate
{
    public Task<PolicyDecision> InterceptFanoutAsync(
        string command, PolicyContext context, string? groupId, CancellationToken cancellationToken = default)
    {
        var question = GovernanceAnswers.Question(context);
        question["command"] = GovernanceAnswers.Redactor.Redact(command);
        question["group_id"] = groupId;
        return GovernanceAnswers.DecideAsync(webhook, question, GovernanceAnswers.Decision, cancellationToken);
    }
}

/// <summary>Local rules for every reader, without a network lookup.</summary>
public sealed class DefaultRulesOutputPolicyGate : IOutputPolicyGate
{
    public Task<IReadOnlyList<RedactionRule>> GetRedactionRulesAsync(
        PolicyContext context, CancellationToken cancellationToken = default) =>
        Task.FromResult(RedactionDefaults.DefaultRules());
}

/// <summary>
/// Asks a webhook what to redact. Port of <c>ext.WebhookOutputPolicyGate</c>.
/// Without an answer the built-in rules apply, so secrets keep getting redacted.
/// </summary>
public sealed partial class WebhookOutputPolicyGate(OperatorWebhook webhook) : IOutputPolicyGate
{
    private const int Capacity = 256;
    private readonly Dictionary<string, Entry> _answers = new();
    internal Func<long> Milliseconds { get; init; } = static () => Environment.TickCount64;

    private sealed class Entry
    {
        internal required Lazy<Task<IReadOnlyList<RedactionRule>>> Answer { get; init; }
        internal long Expires = long.MaxValue;
    }

    // A waiter's cancellation must not cancel a request shared with other readers.
    private async Task<IReadOnlyList<RedactionRule>> FetchAsync(string key, byte[] body)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(webhook.TimeoutS));
        var rules = await GovernanceAnswers.AskEncodedAsync(webhook, body, Read, timeout.Token).ConfigureAwait(false)
            ?? RedactionDefaults.DefaultRules();
        lock (_answers) _answers[key].Expires = Milliseconds() + 1000;
        return rules;
    }

    public async Task<IReadOnlyList<RedactionRule>> GetRedactionRulesAsync(
        PolicyContext context, CancellationToken cancellationToken = default)
    {
        var question = GovernanceAnswers.Question(context);
        question["action"] = "get_redaction_rules";
        cancellationToken.ThrowIfCancellationRequested();
        var body = JsonSerializer.SerializeToUtf8Bytes(question);
        var key = Convert.ToHexString(SHA256.HashData(body));
        Entry entry;
        lock (_answers)
        {
            if (!_answers.TryGetValue(key, out entry!) || entry.Expires <= Milliseconds())
            {
                if (_answers.Count == Capacity)
                {
                    var oldest = _answers.MinBy(pair => pair.Value.Expires);
                    if (oldest.Value.Expires == long.MaxValue) return RedactionDefaults.DefaultRules();
                    _answers.Remove(oldest.Key);
                }
                entry = new Entry { Answer = new(() => FetchAsync(key, body)) };
                _answers[key] = entry;
            }
        }
        var rules = await entry.Answer.Value.WaitAsync(cancellationToken).ConfigureAwait(false);
        return rules.ToArray();
    }

    [GeneratedRegex(@"\A(?:[a-zA-Z0-9 _:@/=-]|\\[dws.]|\[0-9\]|\[A-Za-z0-9\])+\+?\z", RegexOptions.CultureInvariant)]
    private static partial Regex PortablePattern();

    private static List<RedactionRule>? Read(JsonElement answer)
    {
        var rules = new List<RedactionRule>();
        if (!answer.TryGetProperty("rules", out var given)
            || given.ValueKind != JsonValueKind.Array || given.GetArrayLength() > 32)
        {
            return null;
        }

        foreach (var rule in given.EnumerateArray())
        {
            if (rule.ValueKind != JsonValueKind.Object
                || !rule.TryGetProperty("pattern", out var value)
                || GovernanceAnswers.Text(value) is not { Length: <= 256 } pattern || !PortablePattern().IsMatch(pattern))
            {
                return null;
            }

            var read = new RedactionRule(pattern);
            if (rule.TryGetProperty("replacement", out var replacement))
            {
                if (GovernanceAnswers.Text(replacement) is not { Length: >= 1 and <= 64 } text
                    || text.Any(c => c is < ' ' or > '~'))
                {
                    return null;
                }

                read = read with { Replacement = text };
            }

            rules.Add(read);
        }

        return rules;
    }
}
