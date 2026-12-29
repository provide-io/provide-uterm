//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;

namespace Provide.Uterm.Hub;

/// <summary>What becomes of the input of a browser under a policy.</summary>
/// <param name="Text">What to type; null when nothing is.</param>
/// <param name="Held">Whether the browser now waits for an approval.</param>
/// <param name="Blocked">Whether the policy refused it, or no approval could be asked for.</param>
public readonly record struct InputAdmission(string? Text, bool Held = false, bool Blocked = false);

/// <summary>A browser transport that knows who opened it, for the policies that ask.</summary>
public interface IPolicySubject
{
    string SubjectId { get; }

    string? TenantId { get; }

    IReadOnlyList<string> Roles { get; }

    /// <summary>
    /// Whether he has no part in the session, which is public: he sees its terminal, and is
    /// not told of the people in it.
    /// </summary>
    bool OnlyWatches { get; }
}

// How a policy judges what is typed: line by line, and every command of a line.
public sealed partial class TermHub
{
    /// <summary>The line a browser has typed a part of, while a policy waits for its end.</summary>
    private Dictionary<object, string> InputLines { get; } = new();

    internal static bool EndsALine(string text) => text.AsSpan().IndexOfAny('\r', '\n') >= 0;

    /// <summary>The commands of a complete line, each to be judged; the line itself if it is one command.</summary>
    internal static IReadOnlyList<string> PartsOf(string command) =>
        CommandSplitter.Split(command) is { Count: > 1 } parts ? parts : [command];

    /// <summary>
    /// Ask the policy about input. A gate that cannot decide must not become a way
    /// to type unchecked, so a failing one denies.
    /// </summary>
    internal async Task<PolicyDecision> JudgeInputAsync(string part, PolicyContext context, CancellationToken cancellationToken)
    {
        try
        {
            return await PolicyGate.InterceptInputAsync(part, context, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            Log("warning", $"intercept_input_failed worker_id={context.WorkerId} error={ex.Message}");
            return new PolicyDecision { Action = PolicyActions.Deny };
        }
    }

    /// <summary>
    /// Judge what a browser typed, and tell it when the policy refuses. Without a
    /// policy it is typed as it is.
    /// </summary>
    /// <remarks>
    /// An incomplete line is judged and then kept, since a command sent in pieces
    /// would escape judgement; the text to type is then the whole line. Port of the
    /// reference's <c>browser_handlers._handle_input</c>.
    /// </remarks>
    /// <param name="generation">The ownership the input was typed under; an approval is bound to it.</param>
    internal async Task<InputAdmission> AdmitBrowserInputAsync(
        string workerId, object ws, string data, long generation, CancellationToken cancellationToken)
    {
        if (IsNoOpPolicyGate)
        {
            return new InputAdmission(data);
        }

        var context = PreparePolicyContext(workerId, ws, "input");
        bool hasPartialLine;
        lock (SharedLock) hasPartialLine = InputLines.ContainsKey(ws);
        if (!hasPartialLine && !EndsALine(data)
            && await StopBrowserInputAsync(context, ws, data, data, generation, cancellationToken).ConfigureAwait(false) is { } alone)
        {
            return alone;
        }

        string command;
        lock (SharedLock)
        {
            InputLines.Remove(ws, out var before);
            command = before + data;
            if (CodePoints.Count(command) > MaxBufferChars)
            {
                return default;
            }

            if (!EndsALine(command))
            {
                InputLines[ws] = command;
                return default;
            }
        }

        foreach (var part in PartsOf(command))
        {
            if (await StopBrowserInputAsync(context, ws, part, command, generation, cancellationToken).ConfigureAwait(false) is { } stopped)
            {
                return stopped;
            }
        }

        return new InputAdmission(command);
    }

    /// <summary>Ask the policy about <paramref name="part"/>; unless it allows it, refuse or hold <paramref name="command"/>.</summary>
    private async Task<InputAdmission?> StopBrowserInputAsync(
        PolicyContext context, object ws, string part, string command, long generation, CancellationToken cancellationToken)
    {
        var decision = await JudgeInputAsync(part, context, cancellationToken).ConfigureAwait(false);
        if (decision.Action == PolicyActions.Allow)
        {
            return null;
        }

        if (decision.Action != PolicyActions.Hold)
        {
            await SendInputErrorAsync(ws, "Command part blocked by policy: " + part, cancellationToken).ConfigureAwait(false);
            return new InputAdmission(null, Blocked: true);
        }

        var parked = await ParkBrowserForApprovalAsync(context.WorkerId, ws, command, decision, generation, cancellationToken)
            .ConfigureAwait(false);
        if (parked.RequestId is null)
        {
            Log("warning", $"park_for_approval_failed worker_id={context.WorkerId} reason={parked.Reason}");
            if (parked.Reason == ApprovalParkReasons.DuplicateId)
            {
                await SendInputErrorAsync(ws, "Approval request ID collision.", cancellationToken).ConfigureAwait(false);
            }
        }

        return new InputAdmission(null, Held: parked.RequestId is not null, Blocked: parked.RequestId is null);
    }

    internal static Task SendInputErrorAsync(object ws, string message, CancellationToken cancellationToken) =>
        ((IWorkerWs)ws).SendTextAsync(
            ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?>
            {
                ["type"] = "error",
                ["message"] = message,
            }),
            cancellationToken);

    /// <summary>
    /// What a parked browser typed since, or null once there is nothing left, and
    /// then the browser is no longer parked. One transition, so what it types next
    /// cannot overtake what was held.
    /// </summary>
    internal string? TakeHeldOrUnpark(object ws)
    {
        lock (SharedLock)
        {
            if (HoldBuffers.Remove(ws, out var held))
            {
                return held;
            }

            PausedBrowsers.Remove(ws);
            return null;
        }
    }

    /// <summary>
    /// An approved command, then what its browser typed while it waited, judged
    /// again. It stops where that needs an approval of its own.
    /// </summary>
    private sealed class HeldInputReplay(TermHub hub, ApprovalRequest request)
    {
        /// <summary>What became of the replay, unless all of it was typed.</summary>
        public string? Detail { get; private set; }

        public async IAsyncEnumerable<string> TextsAsync(
            [System.Runtime.CompilerServices.EnumeratorCancellation] CancellationToken cancellationToken)
        {
            var browser = request.OriginBrowser!;
            var heldAgain = false;
            try
            {
                yield return request.Command;
                while (!heldAgain && hub.TakeHeldOrUnpark(browser) is { } held)
                {
                    InputAdmission admission;
                    try
                    {
                        admission = await hub.AdmitBrowserInputAsync(
                            request.WorkerId, browser, held, request.OriginGeneration, cancellationToken).ConfigureAwait(false);
                    }
                    catch (Exception ex)
                    {
                        // The browser went away. That is not the worker's failure, which it would be taken for.
                        hub.Log("warning", $"approval_replay_dropped request_id={request.Id} error={ex.Message}");
                        Detail = "replay_failed";
                        continue;
                    }

                    heldAgain = admission.Held;
                    Detail = heldAgain ? "replay_pending" : admission.Blocked ? "replay_blocked" : Detail;
                    if (admission.Text is { } text)
                    {
                        yield return text;
                        hub.RecordBrowserInput(request.WorkerId, text); // It has been sent, or nobody would ask for more.
                    }
                }
            }
            finally
            {
                if (!heldAgain)
                {
                    hub.ReleaseParkedBrowser(browser);
                }
            }
        }
    }

    /// <summary>Keep what a browser typed as an event of its session.</summary>
    internal void RecordBrowserInput(string workerId, string typed) =>
        AppendEventData(workerId, "input_send", new() { ["owner"] = "dashboard_ws", ["keys"] = LoggedKeys(typed) });

    private const int MaxLoggedKeys = 120;

    /// <summary>Keys as an event shows them: the start of them, without their secrets.</summary>
    internal static string LoggedKeys(string keys) => CodePoints.First(WithoutSecrets(keys), MaxLoggedKeys);

    /// <summary>Forget what a browser that is gone was typing.</summary>
    internal void ForgetBrowserInput(object ws)
    {
        InputLines.Remove(ws);
        HoldBuffers.Remove(ws);
        PausedBrowsers.Remove(ws);
    }

    /// <summary>Let the REST lease that waits for <paramref name="request"/>, if one does, type again.</summary>
    private void ReleaseRestInput(ApprovalRequest request)
    {
        lock (SharedLock)
        {
            if (Registry.Get(request.WorkerId)?.HijackSession is { } lease && lease.AwaitingApproval == request.Id)
            {
                lease.AwaitingApproval = null;
            }
        }
    }
}
