//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.Connectors;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

/// <summary>
/// One run of a session: its connector, and the worker that this is presented to the hub as.
/// Both come and go together, for a connector with no worker is a session that everybody is
/// told of and nobody can act on. The reference's <c>HostedSessionRuntime</c>.
/// </summary>
/// <remarks>
/// A connector that cannot reach its other side is made anew after a while, as often as it
/// takes. One whose other side has ended is not: that would run its command once more, which
/// nobody has asked for. One that the hub let go of is presented to it again.
/// </remarks>
/// <param name="build">Makes the connector.</param>
/// <param name="present">Makes the worker of a connector, given the frames it began with, or null when it is only presented again.</param>
/// <param name="mode">Who may type, as the session has it by now.</param>
/// <param name="note">Changes the session's status.</param>
/// <param name="clock">What time it is.</param>
/// <param name="redact">Takes secrets out of an error that is shown.</param>
/// <param name="log">Where a failure is logged.</param>
internal sealed class HostedSession(
    Func<IHostedConnector> build,
    Func<IHostedConnector, IReadOnlyList<Dictionary<string, object?>>?, LocalWorkerLink> present,
    Func<string> mode,
    Action<Action<SessionStatus>> note,
    IClock clock,
    Func<string, string> redact,
    Action<string> log)
{
    /// <summary><c>last_error</c> of a session that nobody stopped.</summary>
    internal const string UpstreamEnded = "the session's program or peer ended";

    internal const string Replaced = "another worker took over this session";

    /// <summary>How long it waits before each new attempt; the last one is for all that follow.</summary>
    internal static readonly TimeSpan[] Backoff =
    [
        TimeSpan.FromMilliseconds(250), TimeSpan.FromMilliseconds(500), TimeSpan.FromSeconds(1), TimeSpan.FromSeconds(2), TimeSpan.FromSeconds(5),
    ];

    private readonly CancellationTokenSource _stop = new();
    private readonly TaskCompletionSource _settled = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly object _gate = new();
    private Task _run = Task.CompletedTask;
    private volatile bool _isOver;
    private volatile IHostedConnector? _connector;
    private volatile LocalWorkerLink? _link;

    /// <summary>Whether it goes on, if only to try again. One that is about to start does.</summary>
    internal bool IsRunning => !_isOver;

    /// <summary>Ends once the session runs, or has failed to for the first time.</summary>
    internal Task Settled => _settled.Task;

    internal void Start()
    {
        lock (_gate)
        {
            if (_stop.IsCancellationRequested) return;
            note(status =>
            {
                status.ConfigPendingRestart = false;
                status.StoppedAt = null;
                status.LastError = null;
                Starting(status);
            });
            _run = Task.Run(RunAsync);
        }
    }

    /// <summary>End it, with all that it started. What the status then says is left to the caller.</summary>
    internal async Task StopAsync()
    {
        Task run;
        lock (_gate)
        {
            _stop.Cancel();
            _isOver = true;
            run = _run;
        }

        _settled.TrySetResult();
        await run.ConfigureAwait(false);
    }

    /// <summary>What the connector makes of the session, or null if it has none.</summary>
    internal string? Analysis() => _connector?.GetAnalysis();

    /// <summary>Have the connector do something, and show what it says to that.</summary>
    internal async Task TellAsync(Func<IHostedConnector, IReadOnlyList<Dictionary<string, object?>>> ask)
    {
        if (_link is { } link) await link.TellAsync(ask).ConfigureAwait(false);
    }

    private static void Starting(SessionStatus status)
    {
        status.LifecycleState = SessionLifecycleState.Starting;
        status.Connected = false;
    }

    private void Rest(string? why) => note(status =>
    {
        status.LifecycleState = SessionLifecycleState.Stopped;
        status.Connected = false;
        status.StoppedAt = clock.Wall();
        status.LastError = why;
    });

    private async Task RunAsync()
    {
        try
        {
            for (var failures = 0; !_stop.IsCancellationRequested; failures++)
            {
                note(Starting);
                try
                {
                    if (await ConnectOnceAsync().ConfigureAwait(false) is { } ended)
                    {
                        log($"hosted_session_ended why={ended}");
                        await DiscardAsync().ConfigureAwait(false);
                        Rest(ended);
                    }

                    return;
                }
                catch (OperationCanceledException) when (_stop.IsCancellationRequested)
                {
                    return;
                }
                catch (Exception refused) when (refused is ArgumentException or NotSupportedException or EgressBlockedException
                    or WebSocketException { InnerException: Transports.UpgradeRefusedException { IsFinal: true } })
                {
                    // It would be refused again.
                    log($"hosted_session_runtime_permanent_failure error={redact(refused.Message)}");
                    Rest(redact(refused.Message));
                    return;
                }
                catch (Exception failed)
                {
                    var error = redact(failed.Message);
                    log($"hosted_session_runtime_failed error={error}");
                    note(status =>
                    {
                        status.LifecycleState = SessionLifecycleState.Error;
                        status.Connected = false;
                        status.LastError = error;
                    });
                }

                _settled.TrySetResult();
                await Task.Delay(Backoff[Math.Min(failures, Backoff.Length - 1)], _stop.Token)
                    .ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            }
        }
        finally
        {
            await DiscardAsync().ConfigureAwait(false);
            _isOver = true;
            _settled.TrySetResult();
        }
    }

    /// <summary>Connect both sides, and return why it ended for good, or null when it was stopped.</summary>
    private async Task<string?> ConnectOnceAsync()
    {
        if (_connector is { } kept && !kept.IsConnected()) await DiscardAsync().ConfigureAwait(false);
        IReadOnlyList<Dictionary<string, object?>>? opening = null;
        if (_connector is null)
        {
            var made = build();
            try
            {
                opening = await made.OpenAsync(_stop.Token).ConfigureAwait(false);
            }
            catch
            {
                await made.EndAsync().ConfigureAwait(false);
                throw;
            }

            _connector = made;
        }

        var link = present(_connector, opening);
        try
        {
            note(status =>
            {
                status.LifecycleState = SessionLifecycleState.Running;
                status.Connected = true;
                status.LastError = null;
            });
            if (!await link.AttachAsync(mode(), _stop.Token).ConfigureAwait(false)) throw new IOException("the hub takes no more workers");
            _link = link;
            _settled.TrySetResult();
            return await link.ServeAsync(_stop.Token).ConfigureAwait(false) switch
            {
                LinkEnd.Stopped => null,
                LinkEnd.UpstreamEnded => UpstreamEnded,
                LinkEnd.Replaced => Replaced,
                _ => throw new IOException("the hub closed the connection"),
            };
        }
        catch (Exception failed) when (failed is not OperationCanceledException)
        {
            await link.RecordFailureAsync(failed.Message).ConfigureAwait(false);
            throw;
        }
        finally
        {
            _link = null;
            await link.DetachAsync().ConfigureAwait(false);
        }
    }

    private async Task DiscardAsync()
    {
        var connector = _connector;
        _connector = null;
        if (connector is not null) await connector.EndAsync().ConfigureAwait(false);
    }
}
