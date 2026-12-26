//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.DeckMux;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    // Advisory control never grants a lease. The browser that queued the text
    // receives it privately and has to use the normal input path to submit it.
    private readonly Dictionary<string, DeckRoom> _turns = new(StringComparer.Ordinal);

    internal sealed record Notice(BrowserWsConn To, Dictionary<string, object?> Frame, long Revision);

    internal sealed class DeckRoom(PresenceStore store, SessionDefinition definition)
    {
        public Dictionary<BrowserWsConn, string> Members { get; } = [];
        private long _revision;

        // Other sockets may have stalled since this notice was prepared.
        // A later turn by the same user must not receive an earlier queue.
        public bool MaySend(WorkerTermState current, Notice notice)
        {
            var tab = notice.To;
            if (_revision != notice.Revision || current.WorkerWs != _worker || current.WorkerArrival != _arrival
                || !tab.IsActive || !current.Browsers.ContainsKey(tab) || !Members.TryGetValue(tab, out var user)) return false;
            if (notice.Frame.GetValueOrDefault("queued_keys") is not string { Length: > 0 }) return true;
            if (!Eligible(current, tab)) return false;
            return notice.Frame["type"] is "presence_update"
                ? user == notice.Frame["user_id"] as string
                : user == notice.Frame["to_user_id"] as string && store.GetOwner()?.UserId == user;
        }

        private readonly List<BrowserWsConn> _waiting = [];
        private readonly Dictionary<BrowserWsConn, string> _keys = [];
        private IWorkerWs? _worker;
        private long _arrival;
        private double _since;
        private bool _warned;

        public void Forget(BrowserWsConn tab)
        {
            _keys.Remove(tab);
            _waiting.Remove(tab);
        }

        private void Reset(double now)
        {
            _since = now;
            _warned = false;
        }

        private void Enqueue(BrowserWsConn tab, double now)
        {
            if (_waiting.Count == 0) Reset(now);
            if (!_waiting.Contains(tab)) _waiting.Add(tab);
        }

        private static bool Eligible(WorkerTermState current, BrowserWsConn tab) =>
            tab.IsActive && !tab.OnlyWatches && current.Browsers.TryGetValue(tab, out var role)
            && (role == "admin" || role == "operator" && current.InputMode == InputModes.Open);

        public List<Notice> Step(double now, WorkerTermState current, BrowserWsConn? tab, Dictionary<string, object?>? message)
        {
            if (current.WorkerWs != _worker || current.WorkerArrival != _arrival)
            {
                _worker = current.WorkerWs;
                _arrival = current.WorkerArrival;
                _revision++;
                _keys.Clear();
                _waiting.Clear();
                store.ClearOwner();
            }
            var owner = store.GetOwner()?.UserId;
            if (tab is null) return CheckIdle(now, current, owner);
            if (!Eligible(current, tab) || !Members.TryGetValue(tab, out var user) || message is null) return [];
            switch (message.GetValueOrDefault("type"))
            {
                case "input":
                case "presence_update" when message.GetValueOrDefault("typing") is true:
                    if (user == owner) Reset(now);
                    break;
                case "control_request":
                    if (owner == null) return Transfer(now, "", tab, "handover");
                    if (user == owner) return Transfer(now, user, null, "handover");
                    Enqueue(tab, now);
                    break;
                case "queued_input" when owner != user && message.GetValueOrDefault("keys") is string { Length: > 0 } keys:
                    Enqueue(tab, now);
                    var raw = DeckKeys.Append(_keys.GetValueOrDefault(tab, ""), keys);
                    _keys[tab] = raw;
                    if (!store.TryGet(user, out var presence)) return [];
                    var frame = presence!.ToDict();
                    frame["type"] = "presence_update";
                    frame["queued_keys"] = DeckKeys.Display(raw);
                    return [new(tab, frame, _revision)];
            }
            return [];
        }

        private List<Notice> CheckIdle(double now, WorkerTermState current, string? owner)
        {
            if (owner == null || definition.AutoTransferIdleS <= 0) return [];
            while (_waiting.Count > 0)
            {
                var next = _waiting[0];
                if (!Eligible(current, next) || Members[next] == owner)
                {
                    Forget(next);
                    continue;
                }
                var remaining = definition.AutoTransferIdleS - (now - _since);
                if (remaining <= 0) return Transfer(now, owner, next, "auto_idle");
                if (remaining > 10 || _warned) break;
                _warned = true;
                return [.. Members.Where(pair => pair.Value == owner).Select(pair => new Notice(pair.Key, new()
                {
                    ["type"] = "auto_transfer_warning",
                    ["from_user_id"] = owner,
                    ["to_user_id"] = Members[next],
                    ["seconds_remaining"] = Math.Ceiling(remaining),
                }, _revision))];
            }
            return [];
        }

        private List<Notice> Transfer(double now, string from, BrowserWsConn? to, string reason)
        {
            _revision++;
            var user = to == null ? "" : Members[to];
            var keys = "";
            if (to == null) store.ClearOwner();
            else
            {
                store.SetOwner(user);
                keys = _keys.GetValueOrDefault(to, "");
                if (definition.KeystrokeQueue != "replay") keys = DeckKeys.Display(keys);
                foreach (var (member, name) in Members)
                    if (name == user) Forget(member);
            }
            Reset(now);
            Notice For(BrowserWsConn tab) => new(tab, new()
            {
                ["type"] = "control_transfer", ["from_user_id"] = from, ["to_user_id"] = user,
                ["reason"] = reason, ["queued_keys"] = tab == to ? keys : "",
            }, _revision);
            var notices = Members.Keys.Where(tab => tab != to).Select(For).ToList();
            if (to != null) notices.Add(For(to));
            return notices;
        }
    }

    private void JoinDeck(string id, BrowserWsConn tab, string user, SessionDefinition definition)
    {
        lock (_deps.Hub.SharedLock)
        {
            if (!_turns.TryGetValue(id, out var room))
                _turns[id] = room = new DeckRoom(_deckMux.GetStore(id)!, definition);
            room.Members[tab] = user;
        }
    }

    private void LeaveDeck(string id, BrowserWsConn tab)
    {
        lock (_deps.Hub.SharedLock)
        {
            if (!_turns.TryGetValue(id, out var room)) return;
            room.Forget(tab);
            room.Members.Remove(tab);
            if (room.Members.Count == 0) _turns.Remove(id);
        }
    }

    private async Task CheckDeckAsync()
    {
        string[] ids;
        lock (_deps.Hub.SharedLock) ids = [.. _turns.Keys];
        foreach (var id in ids) await DeckTurnAsync(id, null, null, _sweeping.Token).ConfigureAwait(false);
    }

    private async Task DeckTurnAsync(string id, BrowserWsConn? tab, Dictionary<string, object?>? frame, CancellationToken ct)
    {
        List<Notice> notices;
        DeckRoom? room;
        lock (_deps.Hub.SharedLock)
        {
            if (!_turns.TryGetValue(id, out room) || _deps.Hub.Registry.Get(id) is not { } current) return;
            notices = room.Step(_clock.Monotonic(), current, tab, frame);
        }
        await SendNoticesAsync(notices, MaySend, ct).ConfigureAwait(false);

        bool MaySend(Notice notice)
        {
            lock (_deps.Hub.SharedLock)
                return _turns.GetValueOrDefault(id) == room && _deps.Hub.Registry.Get(id) is { } current
                    && room.MaySend(current, notice);
        }
    }

    internal static async Task SendNoticesAsync(IEnumerable<Notice> notices, Func<Notice, bool> maySend, CancellationToken ct)
    {
        foreach (var notice in notices)
        {
            if (!maySend(notice)) continue;
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
            limit.CancelAfter(TimeSpan.FromSeconds(2));
            try
            {
                await notice.To.SendTextAsync(ControlChannelCodec.EncodeControlFrame(notice.Frame), limit.Token).ConfigureAwait(false);
            }
            catch (Exception e) when (e is OperationCanceledException or WebSocketException or IOException or InvalidOperationException) { }
        }
    }
}

internal static class DeckKeys
{
    internal static string Append(string before, string keys)
    {
        var text = before + keys;
        var start = text.Length;
        for (var count = 0; start > 0 && count < 256; count++)
        {
            start--;
            if (start > 0 && char.IsLowSurrogate(text[start]) && char.IsHighSurrogate(text[start - 1])) start--;
        }
        return text[start..];
    }

    internal static string Display(string raw)
    {
        var text = raw.Replace("\x1b[A", "↑", StringComparison.Ordinal).Replace("\x1b[B", "↓", StringComparison.Ordinal)
            .Replace("\x1b[C", "→", StringComparison.Ordinal).Replace("\x1b[D", "←", StringComparison.Ordinal);
        var result = new StringBuilder();
        foreach (var key in text)
        {
            var shown = key switch
            {
                '\r' or '\n' => '↵', '\t' => '⇥', '\x7f' or '\b' => '⌫', '\x1b' => '⎋', < ' ' => '\0', _ => key,
            };
            if (shown != '\0') result.Append(shown);
        }
        return result.ToString();
    }
}
