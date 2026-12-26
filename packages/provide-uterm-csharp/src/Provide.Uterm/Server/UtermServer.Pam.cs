//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Security.Cryptography;
using Provide.Uterm.CaptureState;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    private readonly ConcurrentDictionary<(string User, int Pid), SessionDefinition> _logins = new();

    private string? CaptureDirectory => !string.IsNullOrEmpty(_deps.Config.Pam.CaptureSocketDir)
        ? _deps.Config.Pam.CaptureSocketDir : Path.GetDirectoryName(_deps.Config.Pam.NotifySocket);

    private async Task StartPamAsync(CancellationToken stopping)
    {
        var pam = _deps.Config.Pam;
        if (string.IsNullOrEmpty(pam.NotifySocket))
        {
            await AdoptAtStartupAsync().ConfigureAwait(false);
            return;
        }

        // Bind before scanning so that logins arriving during the scan wait in the backlog.
        var listener = await CaptureSocket.BindAsync(pam.NotifySocket, 384, stopping).ConfigureAwait(false);
        try
        {
            await AdoptAtStartupAsync().ConfigureAwait(false);
            var notify = new PamNotify(pam.RequirePeerUids, OnPamEventAsync, message => _deps.Hub.Log("warning", message));
            _sweeps.Add(RunAsync());

            async Task RunAsync()
            {
                using var ended = CancellationTokenSource.CreateLinkedTokenSource(stopping, _sweeping.Token);
                await notify.ListenAsync(listener, ended.Token).ConfigureAwait(false);
            }
        }
        catch
        {
            listener.Dispose();
            throw;
        }
    }

    private async Task OnPamEventAsync(PamEvent login)
    {
        _deps.Hub.Log("info", $"pam_event event={login.Event} pid={login.Pid} mode={login.Mode}");
        var key = (login.Username, login.Pid);
        if (login.Event == "close")
        {
            if (_logins.TryRemove(key, out var def)) await DeleteSessionAsync(def.SessionId, def).ConfigureAwait(false);
            await RelayAsync(login).ConfigureAwait(false);
            return;
        }

        if (await OpenPamAsync(login, key).ConfigureAwait(false)) return;
        await RelayAsync(login).ConfigureAwait(false);
    }

    internal static SessionDefinition NotifyDefinition(PamEvent login, PamConfig pam)
    {
        ProgramConfig.ValidateUsername(login.Username);
        var command = string.IsNullOrEmpty(pam.AutoSessionCommand) ? "/bin/bash" : pam.AutoSessionCommand;
        ProgramConfig.ValidateCommand(command);
        var slug = System.Text.RegularExpressions.Regex.Replace(login.Tty[(login.Tty.LastIndexOf('/') + 1)..],
            "[^a-zA-Z0-9]+", "-").Trim('-');
        var id = $"pam-{login.Username}-{(slug.Length == 0 ? "tty" : slug)}";
        if (login.Mode == "capture" || login.CaptureSocket is not null) id = $"pam-{login.Username}-capture-{login.Pid}-{Tag(login)}";
        else if (login.Tty.Length == 0) id += $"-{login.Pid}-{Tag(login)}";
        if (SessionIdError(id) is { } invalid) throw new ArgumentException(invalid);
        return new SessionDefinition
        {
            SessionId = id,
            DisplayName = $"{login.Username} ({(login.Tty.Length == 0 ? "pam" : login.Tty)})",
            TenantId = pam.TenantId, Tags = ["pam", "notify", login.Username],
            InputMode = "hijack", Visibility = "operator", AutoStart = true, Ephemeral = false,
            ConnectorType = "pty",
            ConnectorConfig = new() { ["command"] = command, ["username"] = login.Username, ["inject"] = false },
        };
    }

    private static string Tag(PamEvent login) => login.StartTicks?.ToString(System.Globalization.CultureInfo.InvariantCulture)
        ?? "r" + Convert.ToHexStringLower(RandomNumberGenerator.GetBytes(4));

    private async Task<bool> OpenPamAsync(PamEvent login, (string User, int Pid) key)
    {
        if (_logins.ContainsKey(key) || _logins.Count >= 8192) return false;
        // Trust the kernel's process identity, never ticks supplied by a notifying peer.
        login = login with { StartTicks = CaptureAdopt.StartTicks(login.Pid) };
        var pam = _deps.Config.Pam;
        if (pam.Mode != "capture" || login.CaptureSocket is not { } path)
        {
            if (!pam.AutoSession) return false;
            SessionDefinition def;
            try { def = NotifyDefinition(login, pam); }
            catch (ArgumentException) { _deps.Hub.Log("warning", "pam_login_refused"); return false; }
            return await StartLoginAsync(login, def, false, null).ConfigureAwait(false);
        }

        if (login.Pid <= 0 || CaptureDirectory is not { } dir || !Path.IsPathFullyQualified(path) || path.Contains('\0')
            || Path.GetDirectoryName(path) != Path.TrimEndingDirectorySeparator(dir)
            || !CaptureAdopt.TrustedDirectory(UnixFiles.Look(dir).Found, UnixFiles.User)) return false;
        if (await OpenCaptureAsync(login).ConfigureAwait(false)) return true;
        _deps.Hub.Log("warning", "pam_capture_open_failed");
        return false;
    }

    private async Task AdoptAtStartupAsync()
    {
        var pam = _deps.Config.Pam;
        await RestoreCapturesAsync(CaptureAdopt.StartTicks).ConfigureAwait(false);
        if (pam.Mode != "capture" || CaptureDirectory is not { Length: > 0 } directory) return;
        try
        {
            var records = CaptureAdopt.Records(directory, message => _deps.Hub.Log("warning", message));
            var (adopted, skipped) = await AdoptAsync(records, CaptureAdopt.StartTicks).ConfigureAwait(false);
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
        foreach (var (pid, login) in records)
        {
            if (login is not null && CaptureDirectory is { } dir && CaptureAdopt.Matches(login, dir, pid, ticks(pid))
                && await OpenCaptureAsync(login, adopted: true).ConfigureAwait(false)) adopted++;
            else skipped++;
        }

        return (adopted, skipped);
    }

    private async Task<bool> OpenCaptureAsync(PamEvent login, bool adopted = false)
    {
        var pam = _deps.Config.Pam;
        var id = $"pam-{login.Username}-capture-{login.Pid}-{Tag(login)}";
        if (pam.CaptureOwner is not ("pam_user" or "none" or "hook") || SessionIdError(id) is not null) return false;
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
        return await StartLoginAsync(login, def, adopted, null).ConfigureAwait(false);
    }

    internal async Task RestoreCapturesAsync(Func<int, long?> ticks)
    {
        if (_captureState is null) return;
        foreach (var record in _captureState.LoadLive())
        {
            var id = record.SessionId;
            if (_deps.Config.Pam.Mode != "capture" || CaptureDirectory is not { Length: > 0 } dir
                || !CaptureAdopt.TrustedDirectory(UnixFiles.Look(dir).Found, UnixFiles.User)
                || !record.Definition.ConnectorConfig.TryGetValue("socket_path", out var socket)
                || socket is not string path || !Path.IsPathFullyQualified(path) || path.Contains('\0')
                || Path.GetDirectoryName(path) != Path.TrimEndingDirectorySeparator(dir)
                || CaptureRecord.LoginOf(id) is not { Pid: > 0 and <= int.MaxValue, StartTicks: > 0 } process
                || ticks((int)process.Pid) != process.StartTicks)
            {
                await _captureState.FinishAsync(record, record.SavedAt).ConfigureAwait(false);
                continue;
            }

            var login = new PamEvent("open", CaptureRecord.PamUser(id)!, "", (int)process.Pid, "capture", path, process.StartTicks);
            await StartLoginAsync(login, record.Definition, true, record).ConfigureAwait(false);
        }
    }

    private async Task<bool> StartLoginAsync(PamEvent login, SessionDefinition def, bool adopted, CaptureRecord? restored)
    {
        var id = def.SessionId;
        if (await ReserveForCreateAsync(id).ConfigureAwait(false) is not null) return false;
        try
        {
            if (_deps.Registry.TryGetDefinition(id, out _)) return false;
            if (restored is null) await RetireSessionRecordingAsync(id).ConfigureAwait(false);
            if (InsertNewSession(def) is not null) return false;
            if (_captureState is { } store && CaptureStateStore.Tracks(def))
            {
                if (restored is not null) store.Adopt(restored);
                else store.Track(def, Convert.ToHexStringLower(RandomNumberGenerator.GetBytes(16)));
            }
        }
        finally { ReleaseId(id); }

        var status = await ActivateSessionAsync(id, def).ConfigureAwait(false);
        if (status?.Connected == true && _logins.TryAdd((login.Username, login.Pid), def))
        {
            if (_captureState is not null) await _captureState.SaveAsync(id).ConfigureAwait(false);
            if (def.ConnectorType == "pty_capture" && restored is null && _deps.Config.Pam.CaptureOwner == "hook") _ = ResolveOwnerAsync(def, login, adopted);
            if (restored is null) await RelayAsync(login, def).ConfigureAwait(false);
            return true;
        }
        await DeleteSessionAsync(id, def).ConfigureAwait(false);
        return false;
    }

    private async Task ResolveOwnerAsync(SessionDefinition def, PamEvent login, bool adopted)
    {
        var reply = await CaptureOwner.AskAsync(_deps.Config.Pam, _deps.Config.Security.EgressProxyUrl,
            login, def.SessionId, adopted, stopping: _sweeping.Token).ConfigureAwait(false);
        if (_sweeping.IsCancellationRequested || reply is { Owner: null, Visibility: null }) return;
        var changed = false;
        if (reply is not null)
        {
            _deps.Registry.PatchSession(def.SessionId, current =>
            {
                if (!ReferenceEquals(def, current) || current.Owner is not null || current.Visibility != "operator") return;
                current.Owner = reply.Owner;
                current.Visibility = reply.Visibility ?? current.Visibility;
                changed = true;
            });
        }

        if (changed && _captureState is not null) await _captureState.SaveAsync(def.SessionId).ConfigureAwait(false);
        if (!changed) _deps.Hub.Log("warning", "pam_capture_owner_hook_failed");
        _deps.Metrics.Increment(changed ? "pam_capture_owner_hook_success_total" : "pam_capture_owner_hook_failed_total", 1);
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
