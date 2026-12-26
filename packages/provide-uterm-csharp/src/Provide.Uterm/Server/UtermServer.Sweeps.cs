//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlPlane;
using Provide.Uterm.Recording;

namespace Provide.Uterm.Server;

/// <summary>
/// What a running server does at intervals: clear away approvals nobody decided, tokens
/// nobody uses and recordings past their retention, and keep the head of its audit chain. Python's <c>app/factory_sweeps.py</c>.
/// </summary>
public sealed partial class UtermServer
{
    private static readonly TimeSpan DefaultApprovalSweepInterval = TimeSpan.FromSeconds(30);
    private static readonly TimeSpan TunnelTokenSweepInterval = TimeSpan.FromSeconds(60);
    private static readonly TimeSpan PreviousSessionSweepInterval = TimeSpan.FromHours(1);
    private static readonly TimeSpan DefaultRecordingSweepInterval = TimeSpan.FromSeconds(300);

    private readonly CancellationTokenSource _sweeping = new();
    private readonly List<Task> _sweeps = [];

    private void StartSweeps()
    {
        // Pending requests past their deadline become a timeout, and long-settled ones are pruned.
        Sweep(_deps.ApprovalSweepInterval ?? DefaultApprovalSweepInterval, _deps.Hub.Approvals.CleanupExpired);
        Sweep(TimeSpan.FromSeconds(1), CheckDeckAsync);
        Sweep(TunnelTokenSweepInterval, ForgetEndedTunnelTokens);
        Sweep(TimeSpan.FromSeconds(_deps.Config.ControlPlane.ReapIntervalS), SweepControlPlaneAsync);
        if (_gateways is { } logins) _sweeps.Add(KeepLookingAsync(logins, _sweeping.Token));
        if (_captureState is { } kept)
        {
            Sweep(PreviousSessionSweepInterval, kept.Prune);
            if (_deps.Config.SessionPersistence.PersistCapture)
            {
                Sweep(TimeSpan.FromSeconds(1), async () =>
                {
                    foreach (var hosted in _hosted.Values)
                        if (hosted.Capture is { } capture) await capture.SaveAsync().ConfigureAwait(false);
                });
            }
        }
        if (_deps.Config.Recording.RetentionS > 0 && _recording is LocalFileStore files)
        {
            Sweep(_deps.RecordingSweepInterval ?? DefaultRecordingSweepInterval, () => DeleteOldRecordings(files));
        }
    }

    private void Sweep(TimeSpan interval, Action work) => Sweep(interval, () =>
    {
        work();
        return Task.CompletedTask;
    });

    private void Sweep(TimeSpan interval, Func<Task> work)
    {
        if (interval > TimeSpan.Zero) _sweeps.Add(RunSweepAsync(interval, work, _sweeping.Token));
    }

    private static async Task RunSweepAsync(TimeSpan interval, Func<Task> work, CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            // Stopping the server stops the sweep.
            await Task.Delay(interval, ct).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            if (!ct.IsCancellationRequested) await work().ConfigureAwait(false);
        }
    }

    private async Task SweepControlPlaneAsync()
    {
        await _deps.Audit.KeepHeadAsync(_sweeping.Token).ConfigureAwait(false);
        try
        {
            var deleted = await _deps.ControlPlane.InTransactionAsync(
                    own => own.ReapAsync(_clock.Wall(), _deps.Config.ControlPlane.ReapRetentionS, _sweeping.Token), _sweeping.Token)
                .ConfigureAwait(false);
            if (deleted > 0) _deps.Hub.Log("info", $"control_plane_reap deleted_rows={deleted}");
        }
        catch (Exception error)
        {
            // The next one may find a control plane that is well again.
            _deps.Hub.Log("error", $"control_plane_reap_error error={error.Message}");
        }
    }

    private void DeleteOldRecordings(LocalFileStore files) => files.DeleteOlderThan(
        _deps.Config.Recording.RetentionS,
        _clock.Wall(),
        _deps.Registry.ListWithDefinitions().Select(item => item.Status!).Where(status => status.LifecycleState != SessionLifecycleState.Stopped)
            .Select(status => status.SessionId).ToHashSet(),
        (path, age) => _deps.Hub.Log("info", $"recording_retention_sweep path={path} age_s={(long)age}"),
        (path, error) => _deps.Hub.Log("error", $"recording_retention_sweep_error path={path} error={error.Message}"));

    private async Task StopSweepsAsync()
    {
        await _sweeping.CancelAsync().ConfigureAwait(false);
        await Task.WhenAll(_sweeps).ConfigureAwait(false);
    }
}
