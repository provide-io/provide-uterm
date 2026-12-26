//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using Provide.Uterm.CaptureState;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    private readonly ConcurrentDictionary<(string User, int Pid), SessionDefinition> _logins = new();

    private async Task AdoptAtStartupAsync()
    {
        var pam = _deps.Config.Pam;
        if (pam.Mode != "capture" || string.IsNullOrEmpty(pam.CaptureSocketDir)) return;
        try
        {
            var (adopted, skipped) = await AdoptAsync(CaptureAdopt.Records(pam.CaptureSocketDir), CaptureAdopt.StartTicks).ConfigureAwait(false);
            _deps.Hub.Log("info", $"pam_capture_adopt adopted={adopted} skipped={skipped}");
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            _deps.Hub.Log("warning", "pam_capture_adopt_skipped reason=directory_unreadable");
        }

        Sweep(TimeSpan.FromSeconds(30), () => ReapLoginsAsync(CaptureAdopt.StartTicks));
    }

    internal async Task<(int Adopted, int Skipped)> AdoptAsync(IEnumerable<(int Pid, PamEvent? Login)> records, Func<int, long?> ticks)
    {
        var adopted = 0;
        var skipped = 0;
        var pam = _deps.Config.Pam;
        foreach (var (pid, login) in records)
        {
            if (login is not null && pam.CaptureSocketDir is { } dir && CaptureAdopt.Matches(login, dir, pid, ticks(pid))
                && await OpenCaptureAsync(login).ConfigureAwait(false)) adopted++;
            else skipped++;
        }

        return (adopted, skipped);
    }

    private async Task<bool> OpenCaptureAsync(PamEvent login)
    {
        var pam = _deps.Config.Pam;
        var id = $"pam-{login.Username}-capture-{login.Pid}-{login.StartTicks}";
        if (pam.CaptureOwner is not ("pam_user" or "none") || CaptureRecord.LoginOf(id) is null) return false;
        var def = new SessionDefinition
        {
            SessionId = id,
            DisplayName = $"{login.Username} ({(login.Tty.Length == 0 ? "pam" : login.Tty)}) [live]",
            Owner = pam.CaptureOwner == "pam_user" ? login.Username : null,
            TenantId = pam.TenantId,
            Tags = ["pam", "capture", login.Username],
            InputMode = "hijack",
            Visibility = "operator",
            ConnectorType = "pty_capture",
            ConnectorConfig = new() { ["socket_path"] = login.CaptureSocket, ["socket_mode"] = pam.CaptureSocketMode },
        };
        if (await ReserveForCreateAsync(id).ConfigureAwait(false) is not null) return false;
        try
        {
            await RetireSessionRecordingAsync(id).ConfigureAwait(false);
            if (InsertNewSession(def) is not null) return false;
        }
        finally { ReleaseId(id); }

        var status = await ActivateSessionAsync(id, def).ConfigureAwait(false);
        if (status?.Connected == true && _logins.TryAdd((login.Username, login.Pid), def)) return true;
        await DeleteSessionAsync(id, def).ConfigureAwait(false);
        return false;
    }

    internal async Task ReapLoginsAsync(Func<int, long?> ticks)
    {
        foreach (var pair in _logins)
        {
            var def = pair.Value;
            if (CaptureRecord.LoginOf(def.SessionId) is not { } login || ticks(pair.Key.Pid) == login.StartTicks) continue;
            if (_logins.TryRemove(pair)) await DeleteSessionAsync(def.SessionId, def).ConfigureAwait(false);
        }
    }
}
