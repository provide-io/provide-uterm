//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

/// <summary>
/// Coming back after a reconnect: the token of the last <c>hello</c> restores the role
/// and, if nobody took it meanwhile, the hijack. Port of Python's <c>_handle_resume</c>.
/// </summary>
public sealed partial class UtermServer
{
    /// <summary>How long a resume waits for the clean-up of the connection it continues.</summary>
    internal TimeSpan ResumeDetachTimeout { get; set; } = TimeSpan.FromSeconds(5);

    /// <summary>What a browser is told of itself. The capabilities are spec/behavior.json hello_defaults.csharp.</summary>
    private Dictionary<string, object?> BrowserHello(
        string workerId, string role, Dictionary<string, object?> state, string resumeToken) => new()
    {
        ["type"] = "hello",
        ["role"] = role,
        ["worker_id"] = workerId,
        ["ts"] = _clock.Wall(),
        ["can_hijack"] = role is "admin",
        ["hijacked"] = state["is_hijacked"],
        ["hijacked_by_me"] = state["hijacked_by_me"],
        ["worker_online"] = state["worker_online"],
        ["input_mode"] = state["input_mode"],
        ["hijack_control"] = "ws",
        ["hijack_step_supported"] = true,
        ["capabilities"] = new Dictionary<string, object?>
        {
            ["hijack_control"] = "ws",
            ["hijack_step_supported"] = true,
        },
        ["mcp_supported"] = false,
        ["vnc_supported"] = true,
        ["resume_supported"] = true,
        ["resume_token"] = resumeToken,
    };

    /// <summary>
    /// Restore what the token of a lost connection stood for. A refusal is for the log: the
    /// peer is not told, as it may be guessing tokens. Whoever the token was given to keeps it
    /// when it is refused, and loses it when anybody else shows it.
    /// </summary>
    private async Task ResumeBrowserAsync(
        string workerId, BrowserWsConn conn, Dictionary<string, object?> frame, CancellationToken ct)
    {
        var token = frame.GetValueOrDefault("token") as string ?? "";
        var (role, reclaimed, refusal) = await RestoreAsync(workerId, conn, token, ct).ConfigureAwait(false);
        if (refusal is null)
        {
            // The new token comes first, and of several browsers with the same old one a single one wins.
            var renewed = await _resumeTokens.MintAsync(workerId, role, conn.Holder).ConfigureAwait(false);
            if (await _resumeTokens.ConsumeAsync(token).ConfigureAwait(false) is not null)
            {
                await WelcomeBackAsync(workerId, conn, role, renewed, reclaimed, ct).ConfigureAwait(false);
                return;
            }

            await _resumeTokens.RevokeAsync(renewed).ConfigureAwait(false);
            refusal = "token_invalid";
            if (reclaimed)
            {
                _ = await _deps.Hub.Lease.TryReleaseWsAsync(workerId, conn, CancellationToken.None).ConfigureAwait(false);
                await _deps.Hub.BroadcastHijackStateAsync(workerId, CancellationToken.None).ConfigureAwait(false);
            }
        }

        _deps.Hub.Log("warning", $"resume_failed worker_id={workerId} reason={refusal}");
    }

    /// <summary>The role a token brings back, and whether the hijack came with it; or why neither did.</summary>
    private async Task<(string Role, bool Reclaimed, string? Refusal)> RestoreAsync(
        string workerId, BrowserWsConn conn, string token, CancellationToken ct)
    {
        if (token.Length == 0) return ("", false, "token_malformed");
        var shown = await _resumeTokens.FindAsync(token).ConfigureAwait(false);
        if (shown is not null && shown.Holder != conn.Holder)
        {
            // They have seen it: from now on it is good for nobody.
            await _resumeTokens.RevokeAsync(token).ConfigureAwait(false);
            return ("", false, "another_holder");
        }

        if (shown is not null && shown.WorkerId == workerId && CurrentResumeToken(conn) != token)
        {
            try
            {
                // The old connection's clean-up writes down whether it held the hijack.
                await shown.Detached.Task.WaitAsync(ResumeDetachTimeout, ct).ConfigureAwait(false);
            }
            catch (TimeoutException)
            {
                _deps.Hub.Log("warning", $"ws_browser_resume_detach_wait_timeout worker_id={workerId}");
            }
        }

        if (await _resumeTokens.FindAsync(token).ConfigureAwait(false) is not { } session || session.WorkerId != workerId) return ("", false, "token_invalid");

        // A session made since under the same id is not the one the token is of. One of the
        // configuration is the same as before a restart, though it was made anew with this server.
        if (!_deps.Registry.TryGetStatus(workerId, out var status)
            || (status.CreatedAt != _configuredAt.GetValueOrDefault(workerId)
                && DateTimeOffset.Parse(status.CreatedAt, CultureInfo.InvariantCulture) > session.IssuedAt))
        {
            return ("", false, "session_gone");
        }

        // A token gives no more than its bearer may do now, and no more than it was issued for.
        var role = LowerRole(conn.Role, session.Role);
        if (!session.WasHijackOwner || role != "admin") return (role, false, null);
        var refusal = await ReclaimAsync(workerId, conn, session.OwnershipVersion, ct).ConfigureAwait(false);
        return (role, refusal is null, refusal is "excused" ? null : refusal);
    }

    /// <summary>
    /// Take the hijack back, which pauses the worker. Null when that is done, <c>excused</c>
    /// when the browser goes on without it, else why it cannot be resumed.
    /// </summary>
    private async Task<string?> ReclaimAsync(string workerId, BrowserWsConn conn, long? version, CancellationToken ct)
    {
        var (ok, reason) = await _deps.Hub.Lease.TryAcquireWsAsync(workerId, conn, version, ct).ConfigureAwait(false);
        if (reason == "ownership_changed")
        {
            // Somebody else had it in between. It is free again, or it is not.
            (ok, reason) = await _deps.Hub.Lease.TryAcquireWsAsync(workerId, conn, ct: ct).ConfigureAwait(false);
        }

        if (ok) return null;
        if (reason == "open_mode") return "excused";
        if (reason != "already_hijacked") return "reclaim_failed";
        return _deps.Config.AllowStaleOwnerRoleResume ? "excused" : "competing_owner";
    }

    private async Task WelcomeBackAsync(
        string workerId, BrowserWsConn conn, string role, string token, bool reclaimed, CancellationToken ct)
    {
        conn.Role = role;
        _deps.Hub.Conn.SetBrowserRole(workerId, conn, role);
        await BindResumeTokenAsync(conn, token).ConfigureAwait(false);
        var hello = BrowserHello(workerId, role, _deps.Hub.Conn.GetBrowserState(workerId, conn), token);
        hello["resumed"] = true;
        await conn.SendTextAsync(ControlChannelCodec.EncodeControlFrame(hello), ct).ConfigureAwait(false);
        await conn.SendTextAsync(
            ControlChannelCodec.EncodeControlFrame(_deps.Hub.Router.HijackStateMsgFor(workerId, conn)), ct).ConfigureAwait(false);
        if (!reclaimed) return;
        await _deps.Hub.BroadcastHijackStateAsync(workerId, ct).ConfigureAwait(false);
        _deps.Hub.AppendEventData(workerId, "hijack_acquired", new Dictionary<string, object?> { ["owner"] = "dashboard_resume" });
    }

    /// <summary>The lower of a browser's own role and that of the token it brings.</summary>
    internal static string LowerRole(string own, string brought)
    {
        string[] ranks = ["viewer", "operator", "admin"];
        var rank = Array.IndexOf(ranks, brought);
        return rank >= 0 && rank < Array.IndexOf(ranks, own) ? brought : own;
    }
}
