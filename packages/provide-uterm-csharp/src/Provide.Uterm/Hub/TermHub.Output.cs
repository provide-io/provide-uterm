//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Provide.Uterm.Frames;
using Provide.Uterm.Patterns;
using Provide.Uterm.Redaction;

namespace Provide.Uterm.Hub;

// What the output policy lets a principal see of a terminal. The hub keeps one copy
// of everything; each reader is shown it by the rules for its role.
public sealed partial class TermHub
{
    /// <summary>The operator's output policy, or null for none.</summary>
    public IOutputPolicyGate? OutputPolicyGate { get; }

    /// <summary>What to redact for a principal; null when there is no policy, or it hides nothing.</summary>
    internal async Task<StreamRedactor?> RedactorForAsync(PolicyContext context, CancellationToken cancellationToken)
    {
        if (OutputPolicyGate is null) return null;
        var rules = await OutputPolicyGate.GetRedactionRulesAsync(context, cancellationToken).ConfigureAwait(false);
        return rules.Count == 0 ? null : new StreamRedactor(rules);
    }

    /// <summary>The session's screen, as the policy lets <paramref name="context"/> see it; null for none.</summary>
    public Task<Dictionary<string, object?>?> GetLastSnapshotForAsync(
        PolicyContext context, CancellationToken cancellationToken = default) =>
        ShownToAsync(Router.GetLastSnapshot(context.WorkerId), context, cancellationToken);

    /// <summary>A screen, as the policy lets <paramref name="context"/> see it; null for none.</summary>
    internal async Task<Dictionary<string, object?>?> ShownToAsync(
        Dictionary<string, object?>? snapshot, PolicyContext context, CancellationToken cancellationToken)
    {
        return snapshot is not null && await RedactorForAsync(context, cancellationToken).ConfigureAwait(false) is { } redactor
            ? OutputRedaction.Data("snapshot", snapshot, redactor)
            : snapshot;
    }

    /// <summary>Whether a frame shows what the output policy is for.</summary>
    internal static bool IsForThePolicy(Dictionary<string, object?> frame) =>
        frame.GetValueOrDefault("type") is FrameTypeNames.Term or FrameTypeNames.Snapshot or FrameTypeNames.Analysis;

    /// <summary>Whether a frame says who is in the session, or who types in it from elsewhere.</summary>
    internal static bool IsForPeople(Dictionary<string, object?> frame) => frame.GetValueOrDefault("type") is
        FrameTypeNames.PresenceSync or FrameTypeNames.PresenceUpdate or FrameTypeNames.PresenceLeave
        or FrameTypeNames.ControlTransfer or "fanout_input";

    /// <summary>Whether a browser is one that a frame is for, which may be for the people of the session alone.</summary>
    internal static bool IsFor(object browser, bool forPeople) => !forPeople || browser is not IPolicySubject { OnlyWatches: true };

    /// <summary>
    /// The session's recent events, as the policy lets <paramref name="context"/> see them.
    /// It is asked once for all. Whoever <paramref name="onlyWatches"/> is not told of the
    /// people in the session.
    /// </summary>
    public async Task<List<Dictionary<string, object?>>> GetRecentEventsForAsync(
        PolicyContext context, int limit, int afterSeq = 0, bool onlyWatches = false, CancellationToken cancellationToken = default)
    {
        var events = Router.GetRecentEvents(context.WorkerId, limit, afterSeq);
        if (onlyWatches) events = events.Select(OutputRedaction.WithoutPeople).OfType<Dictionary<string, object?>>().ToList();
        return await RedactorForAsync(context, cancellationToken).ConfigureAwait(false) is { } redactor
            ? events.Select(evt => OutputRedaction.Event(evt, redactor)).ToList()
            : events;
    }

    /// <summary>
    /// How <paramref name="context"/> sees events as they happen; null if as they are.
    /// If not, the pattern has to be given here and not to the bus: matched against
    /// the stored event, it would tell the reader what its own copy hides.
    /// </summary>
    /// <exception cref="ArgumentException">The pattern is refused.</exception>
    public EventView? EventViewFor(PolicyContext context, string? pattern, bool onlyWatches = false) =>
        OutputPolicyGate is null && !onlyWatches ? null : new EventView(this, context, pattern, onlyWatches);
}

/// <summary>What one reader may see of a session's events as they happen. Port of <c>event_view.EventView</c>.</summary>
/// <remarks>
/// Every subscriber gets the same event. Its role was settled when it subscribed;
/// its rules are asked for with every event, as they are for every live frame.
/// </remarks>
public sealed class EventView
{
    private readonly TermHub _hub;
    private readonly PolicyContext _context;
    private readonly Regex? _pattern;

    private readonly bool _onlyWatches;

    internal EventView(TermHub hub, PolicyContext context, string? pattern, bool onlyWatches)
    {
        _onlyWatches = onlyWatches;
        _hub = hub;
        _context = context;
        _pattern = pattern is null ? null : BoundedPattern.Compile(pattern, BoundedPattern.DefaultMaxLength);
    }

    /// <summary>The event as the reader may see it; null if it is not for him, or his pattern does not match that.</summary>
    public async Task<Dictionary<string, object?>?> ShowAsync(
        Dictionary<string, object?> evt, CancellationToken cancellationToken = default)
    {
        if (_onlyWatches)
        {
            if (OutputRedaction.WithoutPeople(evt) is not { } seen) return null;
            evt = seen;
        }

        if (OutputRedaction.IsContent(evt["type"] as string)
            && await _hub.RedactorForAsync(_context, cancellationToken).ConfigureAwait(false) is { } redactor)
        {
            evt = OutputRedaction.Event(evt, redactor);
        }

        return _pattern is null || EventBus.ScreenMatches(evt, _pattern) ? evt : null;
    }
}
