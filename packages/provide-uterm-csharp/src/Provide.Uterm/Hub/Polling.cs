//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text.RegularExpressions;

namespace Provide.Uterm.Hub;

/// <summary>
/// Waits for a worker's screen: for one a caller has not read yet, or for what he
/// expects before he types at it. Port of <c>PollingCoordinator</c>.
/// </summary>
internal sealed class PollingCoordinator(TermHub hub)
{
    /// <summary>The longest pattern a guard may be, in characters.</summary>
    internal const int MaxExpectRegexLength = 200;

    private const int MinTimeoutMs = 50;
    private const int MinPollIntervalMs = 20;
    private const double SnapshotPollSeconds = 0.08;
    internal const string NotSatisfied = "prompt_guard_not_satisfied";

    /// <summary>
    /// Ask the worker for its screen and wait until there is one newer than the event
    /// <paramref name="afterEventSeq"/>, but no longer than <paramref name="timeoutMs"/>.
    /// Null when none came. The clock could not tell: a worker shows a change by itself,
    /// so the screen that is wanted is often there just before it is asked for.
    /// </summary>
    internal async Task<Dictionary<string, object?>?> WaitForSnapshotAsync(
        string workerId, int timeoutMs, int afterEventSeq, CancellationToken ct)
    {
        var end = hub.Clock.Monotonic() + (timeoutMs / 1000.0);
        await hub.Presence.RequestSnapshotAsync(workerId, ct).ConfigureAwait(false);
        while (hub.Registry.Get(workerId) is not null)
        {
            var snapshot = hub.Router.GetLastSnapshot(workerId);
            if (snapshot?["event_seq"] is int seq && seq > afterEventSeq) return snapshot;
            if (hub.Clock.Monotonic() >= end)
            {
                hub.Metric("snapshot_wait_timeout", 1);
                hub.Log("warning", $"snapshot_wait_timeout worker_id={workerId} timeout_ms={timeoutMs}");
                break;
            }

            await hub.Clock.SleepAsync(SnapshotPollSeconds, ct).ConfigureAwait(false);
        }

        return null;
    }

    /// <summary>
    /// Wait until the screen shows the prompt and matches the pattern, whichever are
    /// given, but no longer than <paramref name="timeoutMs"/>. Matched at once when
    /// neither is given. The reason is null exactly when it matched.
    /// </summary>
    internal async Task<(string? Reason, Dictionary<string, object?>? Snapshot)> WaitForGuardAsync(
        string workerId, string? expectPromptId, string? expectRegex, int timeoutMs, int pollIntervalMs, CancellationToken ct)
    {
        Regex? pattern;
        try
        {
            pattern = CompileGuard(expectRegex);
        }
        catch (ArgumentException error)
        {
            return (error.Message, null);
        }

        if (string.IsNullOrEmpty(expectPromptId) && pattern is null)
        {
            var shown = hub.Router.GetLastSnapshot(workerId);
            await hub.Presence.RequestSnapshotAsync(workerId, ct).ConfigureAwait(false);
            return (null, shown);
        }

        var end = hub.Clock.Monotonic() + (Math.Max(MinTimeoutMs, timeoutMs) / 1000.0);
        var interval = Math.Max(MinPollIntervalMs, pollIntervalMs) / 1000.0;
        Dictionary<string, object?>? snapshot = null;
        var lastTs = 0.0;
        await hub.Presence.RequestSnapshotAsync(workerId, ct).ConfigureAwait(false);
        while (hub.Clock.Monotonic() < end)
        {
            snapshot = hub.Router.GetLastSnapshot(workerId);
            if (Matches(snapshot, expectPromptId, pattern)) return (null, snapshot);

            // Ask again only if nothing came since the last look, or a worker that
            // streams its screen anyway would be flooded.
            var ts = Timestamp(snapshot);
            if (ts <= lastTs) await hub.Presence.RequestSnapshotAsync(workerId, ct).ConfigureAwait(false);
            lastTs = ts;
            await hub.Clock.SleepAsync(interval, ct).ConfigureAwait(false);
        }

        return (NotSatisfied, snapshot);
    }

    /// <summary>Whether a screen shows the prompt and matches the pattern. No screen never does.</summary>
    internal static bool Matches(Dictionary<string, object?>? snapshot, string? expectPromptId, Regex? pattern)
    {
        if (snapshot is null) return false;
        if (!string.IsNullOrEmpty(expectPromptId) && MessageRouter.PromptId(snapshot) != expectPromptId) return false;
        if (pattern is null) return true;
        try
        {
            return pattern.IsMatch(Convert.ToString(snapshot.GetValueOrDefault("screen"), CultureInfo.InvariantCulture) ?? "");
        }
        catch (RegexMatchTimeoutException)
        {
            // Not judged is not matched: the keys stay where they are.
            return false;
        }
    }

    /// <summary>The compiled guard, or null for none.</summary>
    /// <exception cref="ArgumentException">The pattern is too long, unsafe, or not a regular expression.</exception>
    internal static Regex? CompileGuard(string? pattern)
    {
        if (string.IsNullOrEmpty(pattern)) return null;
        if (pattern.EnumerateRunes().Count() > MaxExpectRegexLength) throw new ArgumentException("expect_regex too long");
        try
        {
            WatchPattern.RefuseUnsafe(pattern);
        }
        catch (ArgumentException error)
        {
            throw new ArgumentException("unsafe expect_regex: " + error.Message, error);
        }

        try
        {
            return new Regex(
                pattern, RegexOptions.IgnoreCase | RegexOptions.Multiline | RegexOptions.CultureInvariant, TimeSpan.FromSeconds(1));
        }
        catch (RegexParseException error)
        {
            throw new ArgumentException("invalid expect_regex: " + error.Message, error);
        }
    }

    private static double Timestamp(Dictionary<string, object?>? snapshot) => snapshot?.GetValueOrDefault("ts") switch
    {
        double ts => ts,
        long ts => ts,
        int ts => ts,
        _ => 0,
    };
}
