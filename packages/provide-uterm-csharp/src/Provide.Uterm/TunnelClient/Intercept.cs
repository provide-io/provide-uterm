//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;

namespace Provide.Uterm.TunnelClient;

/// <summary>What somebody has decided about a request that was held. Port of <c>tunnel/intercept.py</c>.</summary>
public sealed class InterceptDecision
{
    public string Action { get; init; } = "forward"; // forward | drop | modify
    public Dictionary<string, string>? Headers { get; init; }
    public byte[]? Body { get; init; }
}

public static class InterceptHeaders
{
    /// <summary>
    /// Headers an operator-controlled browser MUST NOT inject into a forwarded
    /// request (hop-by-hop, framing, identity/authority).
    /// </summary>
    private static readonly HashSet<string> Denylisted = new(StringComparer.OrdinalIgnoreCase)
    {
        "connection", "keep-alive", "proxy-authenticate", "proxy-authorization",
        "te", "trailer", "transfer-encoding", "upgrade",
        "content-length",
        "host", "authorization", "cookie", "forwarded",
        "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip",
    };

    public static (Dictionary<string, string> Cleaned, List<string> Dropped) SanitizeHeaders(
        IReadOnlyDictionary<string, string> raw)
    {
        var cleaned = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var dropped = new List<string>();
        foreach (var (k, v) in raw)
        {
            if (Denylisted.Contains(k))
            {
                dropped.Add(k);
                continue;
            }

            cleaned[k] = v;
        }

        dropped.Sort(StringComparer.Ordinal);
        return (cleaned, dropped);
    }

    /// <summary>
    /// Parse an http_action message from the browser into an InterceptDecision.
    /// Unknown actions fall back to "forward"; invalid body_b64 is ignored.
    /// </summary>
    public static InterceptDecision ParseActionMessage(IReadOnlyDictionary<string, object?> msg)
    {
        var action = "forward";
        if (msg.TryGetValue("action", out var a) && a is string s)
        {
            action = s;
        }

        if (action is not ("forward" or "drop" or "modify"))
        {
            action = "forward";
        }

        var d = new InterceptDecision { Action = action };
        if (action != "modify")
        {
            return d;
        }

        Dictionary<string, string>? headers = null;
        if (msg.TryGetValue("headers", out var rawHeaders) && rawHeaders is IReadOnlyDictionary<string, object?> map)
        {
            headers = SanitizeHeaders(map.ToDictionary(one => one.Key, one => StringifyHeaderValue(one.Value))).Cleaned;
        }

        byte[]? body = null;
        if (msg.TryGetValue("body_b64", out var b64Obj) && b64Obj is string b64)
        {
            // Python's strict decoder takes no spaces, which .NET's overlooks.
            var held = new byte[b64.Length];
            if (!b64.Any(char.IsWhiteSpace) && Convert.TryFromBase64String(b64, held, out var count)) body = held[..count];
        }

        return new InterceptDecision { Action = action, Headers = headers, Body = body };
    }

    internal static string StringifyHeaderValue(object? v) =>
        v switch
        {
            null => "",
            string s => s,
            bool b => b ? "True" : "False",
            double d when d == Math.Truncate(d) => ((long)d).ToString(CultureInfo.InvariantCulture),
            float f when f == Math.Truncate(f) => ((long)f).ToString(CultureInfo.InvariantCulture),
            IFormattable f => f.ToString(null, CultureInfo.InvariantCulture) ?? "",
            _ => v.ToString() ?? "",
        };
}

/// <summary>
/// Holds requests until somebody has decided about them, or the time for that is over. Port of
/// <c>InterceptGate</c> in <c>tunnel/intercept.py</c>.
/// </summary>
public sealed class InterceptGate(double timeoutS = 30, string timeoutAction = "forward")
{
    private readonly object _gate = new();
    private readonly Dictionary<string, TaskCompletionSource<InterceptDecision>> _pending = new();
    private bool _enabled;
    private bool _inspectEnabled = true;

    public double TimeoutS { get; } = timeoutS < 1.0 ? 1.0 : timeoutS;

    public string TimeoutAction { get; } = timeoutAction is "drop" ? timeoutAction : "forward";

    /// <summary>Whether requests are held at all.</summary>
    public bool Enabled
    {
        get { lock (_gate) return _enabled; }
        set { lock (_gate) _enabled = value; }
    }

    /// <summary>Whether requests are shown.</summary>
    public bool InspectEnabled
    {
        get { lock (_gate) return _inspectEnabled; }
        set { lock (_gate) _inspectEnabled = value; }
    }

    /// <summary>How many requests nobody has decided about yet.</summary>
    public int PendingCount
    {
        get { lock (_gate) return _pending.Count; }
    }

    /// <summary>Whether there was a request of that name to decide about. The first decision stands.</summary>
    public bool Resolve(string requestId, InterceptDecision decision)
    {
        lock (_gate) return _pending.Remove(requestId, out var waiting) && waiting.TrySetResult(decision);
    }

    /// <summary>Decide about all that are held, and say how many those were.</summary>
    public int CancelAll(string action)
    {
        lock (_gate)
        {
            var count = _pending.Count;
            foreach (var waiting in _pending.Values) waiting.TrySetResult(new InterceptDecision { Action = action });
            _pending.Clear();
            return count;
        }
    }

    /// <summary>
    /// What is decided about a request. It is held from the moment that this is called, so that
    /// whoever is told of it afterwards cannot answer too early.
    /// </summary>
    public Task<InterceptDecision> AwaitDecisionAsync(string requestId, CancellationToken cancellationToken = default)
    {
        var waiting = new TaskCompletionSource<InterceptDecision>(TaskCreationOptions.RunContinuationsAsynchronously);
        lock (_gate) _pending[requestId] = waiting;
        return WaitAsync(requestId, waiting.Task, cancellationToken);
    }

    private async Task<InterceptDecision> WaitAsync(string requestId, Task<InterceptDecision> decided, CancellationToken cancellationToken)
    {
        try
        {
            return await decided.WaitAsync(TimeSpan.FromSeconds(TimeoutS), cancellationToken).ConfigureAwait(false);
        }
        catch (Exception error) when (error is TimeoutException or OperationCanceledException)
        {
            // Whoever decided in this very moment has decided.
            return Resolve(requestId, new InterceptDecision { Action = TimeoutAction }) || !decided.IsCompleted
                ? new InterceptDecision { Action = TimeoutAction }
                : await decided.ConfigureAwait(false);
        }
    }
}
