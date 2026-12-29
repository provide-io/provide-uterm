//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.Json;

namespace Provide.Uterm.Shell;

/// <summary>Ushell command implementations. Port of Go shell/cmd_*.go.</summary>
internal static class Commands
{
    public const string KvPrefix = "session:";
    private const int LongestSessionId = 200;

    public static async Task<ShellResult> CmdSessionsAsync(ShellContext? c, CancellationToken ct)
    {
        if (c?.ListKvSessions is null)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg("list_kv_sessions not available in this context") + ShellOutput.Prompt);
        }

        IReadOnlyList<IReadOnlyDictionary<string, object?>> sessions;
        try
        {
            sessions = await c.ListKvSessions(ct).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg(ex.Message) + ShellOutput.Prompt);
        }

        if (sessions.Count == 0)
        {
            return ShellResult.OfText(ShellOutput.InfoMsg("no sessions found") + ShellOutput.Prompt);
        }

        var rows = new List<IReadOnlyList<string>>();
        foreach (var s in sessions)
        {
            var status = StrUtil.Truthy(s.TryGetValue("connected", out var conn) ? conn : null) ? "live" : "idle";
            rows.Add(new[]
            {
                ShellOutput.Plain(StrUtil.StrOrDefault(s, "session_id", "?")),
                ShellOutput.Plain(StrUtil.StrOrDefault(s, "lifecycle_state", "?")),
                ShellOutput.Plain(StrUtil.StrOrDefault(s, "connector_type", "?")),
                status,
            });
        }

        var table = ShellOutput.FmtTable(rows, new[] { "session_id", "state", "type", "status" });
        return ShellResult.OfText(table + ShellOutput.Prompt);
    }

    /// <summary>End a session for good, and say whether there was one.</summary>
    public static async Task<ShellResult> CmdSessionsKillAsync(ShellContext? c, string sessionId, CancellationToken ct)
    {
        if (sessionId.EnumerateRunes().Count() is 0 or > LongestSessionId || !sessionId.EnumerateRunes().All(StrUtil.IsOfSessionId))
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg("usage: sessions kill <session_id>") + ShellOutput.Prompt);
        }

        if (c?.EndSession is not { } endSession)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg("SESSION_RUNTIME DO binding not available") + ShellOutput.Prompt);
        }

        try
        {
            var said = await endSession(sessionId, ct).ConfigureAwait(false)
                ? ShellOutput.SuccessMsg("ended " + sessionId)
                : ShellOutput.ErrorMsg("session not found: " + sessionId);
            return ShellResult.OfText(said + ShellOutput.Prompt);
        }
        catch (Exception ex)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg(ex.Message) + ShellOutput.Prompt);
        }
    }

    public static async Task<ShellResult> CmdKvAsync(ShellContext? c, string arg, CancellationToken ct)
    {
        var kv = c?.Env?.Registry();
        if (kv is null)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg("SESSION_REGISTRY KV binding not available") + ShellOutput.Prompt);
        }

        var subParts = StrUtil.PySplit1(arg);
        var sub = subParts is { Length: > 0 } ? subParts[0].ToLowerInvariant() : "";
        var keyArg = subParts is { Length: > 1 } ? StrUtil.PyStrip(subParts[1]) : "";

        try
        {
            switch (sub)
            {
                case "list":
                {
                    var names = await kv.ListAsync(KvPrefix, ct).ConfigureAwait(false);
                    var kept = names.Where(n => n.Length > 0).Select(n => "  " + ShellOutput.Cyan + ShellOutput.Plain(n) + ShellOutput.Reset).ToList();
                    if (kept.Count == 0)
                    {
                        return ShellResult.OfText(ShellOutput.InfoMsg("no keys found") + ShellOutput.Prompt);
                    }

                    return ShellResult.OfText(string.Join("\r\n", kept) + "\r\n" + ShellOutput.Prompt);
                }
                case "get":
                {
                    if (keyArg.Length == 0)
                    {
                        return ShellResult.OfText(ShellOutput.ErrorMsg("usage: kv get <key>") + ShellOutput.Prompt);
                    }

                    var fullKey = WithPrefix(keyArg);
                    var value = await kv.GetAsync(fullKey, ct).ConfigureAwait(false);
                    if (value is null)
                    {
                        return ShellResult.OfText(ShellOutput.InfoMsg("key not found: " + fullKey) + ShellOutput.Prompt);
                    }

                    return ShellResult.OfText(ShellOutput.Dim + fullKey + ShellOutput.Reset + "\r\n" + ShellOutput.Plain(SessionEntry.AsShown(value)) + "\r\n" + ShellOutput.Prompt);
                }
                case "set":
                {
                    if (keyArg.Length == 0)
                    {
                        return ShellResult.OfText(ShellOutput.ErrorMsg("usage: kv set <key> <value>") + ShellOutput.Prompt);
                    }

                    var kvParts = StrUtil.PySplit1(keyArg);
                    if (kvParts is null || kvParts.Length < 2)
                    {
                        return ShellResult.OfText(ShellOutput.ErrorMsg("usage: kv set <key> <value>") + ShellOutput.Prompt);
                    }

                    var fullKey = WithPrefix(kvParts[0]);
                    await kv.PutAsync(fullKey, kvParts[1], ct).ConfigureAwait(false);
                    return ShellResult.OfText(ShellOutput.SuccessMsg("set " + fullKey) + ShellOutput.Prompt);
                }
                case "delete":
                {
                    if (keyArg.Length == 0)
                    {
                        return ShellResult.OfText(ShellOutput.ErrorMsg("usage: kv delete <key>") + ShellOutput.Prompt);
                    }

                    var fullKey = WithPrefix(keyArg);
                    await kv.DeleteAsync(fullKey, ct).ConfigureAwait(false);
                    return ShellResult.OfText(ShellOutput.SuccessMsg("deleted " + fullKey) + ShellOutput.Prompt);
                }
                default:
                    return ShellResult.OfText(
                        ShellOutput.ErrorMsg("usage: kv list | kv get <key> | kv set <key> <value> | kv delete <key>") +
                        ShellOutput.Prompt);
            }
        }
        catch (Exception ex)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg(ex.Message) + ShellOutput.Prompt);
        }
    }

    public static async Task<ShellResult> CmdStorageAsync(ShellContext? c, string arg, CancellationToken ct)
    {
        if (c?.Storage is null)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg("storage not available in this context") + ShellOutput.Prompt);
        }

        var storage = c.Storage;
        var subParts = StrUtil.PySplit1(arg);
        var sub = subParts is { Length: > 0 } ? subParts[0].ToLowerInvariant() : "";
        var keyArg = subParts is { Length: > 1 } ? StrUtil.PyStrip(subParts[1]) : "";

        try
        {
            switch (sub)
            {
                case "list":
                {
                    var keys = await storage.ListAsync(ct).ConfigureAwait(false);
                    var kept = keys.Where(k => k.Length > 0).Select(k => "  " + ShellOutput.Cyan + ShellOutput.Plain(k) + ShellOutput.Reset).ToList();
                    if (kept.Count == 0)
                    {
                        return ShellResult.OfText(ShellOutput.InfoMsg("no storage keys found") + ShellOutput.Prompt);
                    }

                    return ShellResult.OfText(string.Join("\r\n", kept) + "\r\n" + ShellOutput.Prompt);
                }
                case "get":
                {
                    if (keyArg.Length == 0)
                    {
                        return ShellResult.OfText(ShellOutput.ErrorMsg("usage: storage get <key>") + ShellOutput.Prompt);
                    }

                    var value = await storage.GetAsync(keyArg, ct).ConfigureAwait(false);
                    if (value is null)
                    {
                        return ShellResult.OfText(ShellOutput.InfoMsg("key not found: " + keyArg) + ShellOutput.Prompt);
                    }

                    return ShellResult.OfText(ShellOutput.Dim + keyArg + ShellOutput.Reset + "\r\n" + ShellOutput.Plain(value) + "\r\n" + ShellOutput.Prompt);
                }
                default:
                    return ShellResult.OfText(ShellOutput.ErrorMsg("usage: storage list | storage get <key>") + ShellOutput.Prompt);
            }
        }
        catch (Exception ex)
        {
            return ShellResult.OfText(ShellOutput.ErrorMsg(ex.Message) + ShellOutput.Prompt);
        }
    }

    private static string WithPrefix(string key) =>
        key.StartsWith(KvPrefix, StringComparison.Ordinal) ? key : KvPrefix + key;
}
