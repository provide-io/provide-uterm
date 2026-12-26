//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.CompilerServices;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.DeckMux;

/// <summary>Host hub capability: fan-out a DeckMux message to all browsers on a worker.</summary>
public interface IDeckMuxBroadcaster
{
    Task BroadcastAsync(string workerId, Dictionary<string, object?> msg, CancellationToken ct = default);
}

/// <summary>
/// Mutable session presence state (scroll/pin/owner). Distinct from identity
/// UserPresence. The object-typed members hold what the browser sent, whatever
/// its JSON type, because Python stores and re-broadcasts these unconverted.
/// </summary>
public sealed class SessionPresence
{
    public string UserId { get; set; } = "";
    public string Name { get; set; } = "";
    public string Color { get; set; } = "#4a9eff";
    public string Role { get; set; } = "viewer";
    public string Initials { get; set; } = "??";
    public object? ScrollLine { get; set; } = 0;
    public object? ScrollRange { get; set; }
    public object? TotalLines { get; set; } = 0;
    public Dictionary<string, object?>? Selection { get; set; }
    public Dictionary<string, object?>? Pin { get; set; }
    public object? Typing { get; set; } = false;
    public string QueuedKeys { get; set; } = "";
    public object? Cols { get; set; } = 0;
    public object? Rows { get; set; } = 0;
    public bool IsOwner { get; set; }
    public double LastActivityAt { get; set; }

    public Dictionary<string, object?> ToDict() => new()
    {
        ["user_id"] = UserId,
        ["name"] = Name,
        ["color"] = Color,
        ["role"] = Role,
        ["initials"] = Initials,
        ["scroll_line"] = ScrollLine,
        ["scroll_range"] = ScrollRange ?? new List<object?> { 0, 0 },
        ["total_lines"] = TotalLines,
        ["selection"] = Selection,
        ["pin"] = Pin,
        ["typing"] = Typing,
        ["queued_keys"] = QueuedKeys,
        ["cols"] = Cols,
        ["rows"] = Rows,
        ["is_owner"] = IsOwner,
    };
}

/// <summary>Per-session presence registry (Python/Go PresenceStore).</summary>
public sealed class PresenceStore
{
    private readonly object _lock = new();
    private readonly Dictionary<string, SessionPresence> _users = new();
    private readonly List<string> _order = new();

    public int Count
    {
        get { lock (_lock) return _users.Count; }
    }

    /// <summary>The colours in use.</summary>
    public HashSet<string> TakenColors()
    {
        lock (_lock) return _users.Values.Select(user => user.Color).ToHashSet();
    }

    public SessionPresence Add(string userId, string name, string color, string role, string initials)
    {
        lock (_lock)
        {
            var p = new SessionPresence
            {
                UserId = userId,
                Name = name,
                Color = color,
                Role = role,
                Initials = initials,
                LastActivityAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0,
            };
            if (!_users.ContainsKey(userId))
            {
                _order.Add(userId);
            }

            _users[userId] = p;
            return p;
        }
    }

    public bool TryGet(string userId, out SessionPresence? user)
    {
        lock (_lock)
        {
            return _users.TryGetValue(userId, out user);
        }
    }

    public SessionPresence? GetOwner()
    {
        lock (_lock)
        {
            return _users.Values.FirstOrDefault(u => u.IsOwner);
        }
    }

    public void SetOwner(string userId)
    {
        lock (_lock)
        {
            foreach (var u in _users.Values)
            {
                u.IsOwner = u.UserId == userId;
            }
        }
    }

    public void ClearOwner()
    {
        lock (_lock)
        {
            foreach (var u in _users.Values)
            {
                u.IsOwner = false;
            }
        }
    }

    /// <summary>
    /// Apply fields to a user. Not ok when the user is absent or any value is
    /// refused (see <see cref="PresenceValue"/>); the stored user is then
    /// unchanged.
    /// </summary>
    public (SessionPresence? User, bool Ok) Update(string userId, Dictionary<string, object?> fields)
    {
        lock (_lock)
        {
            if (!_users.TryGetValue(userId, out var p))
            {
                return (null, false);
            }

            var accepted = new Dictionary<string, object?>();
            foreach (var (k, v) in fields)
            {
                if (!PresenceValue.TryAccept(k, v, out var stored))
                {
                    return (null, false);
                }

                accepted[k] = stored;
            }

            foreach (var (k, v) in accepted)
            {
                switch (k)
                {
                    case "scroll_line":
                        p.ScrollLine = v;
                        break;
                    case "scroll_range":
                        p.ScrollRange = v;
                        break;
                    case "total_lines":
                        p.TotalLines = v;
                        break;
                    case "selection":
                        p.Selection = (Dictionary<string, object?>?)v;
                        break;
                    case "pin":
                        p.Pin = (Dictionary<string, object?>?)v;
                        break;
                    case "typing":
                        p.Typing = v;
                        break;
                    case "cols":
                        p.Cols = v;
                        break;
                    case "rows":
                        p.Rows = v;
                        break;
                    case "queued_keys":
                        p.QueuedKeys = v?.ToString() ?? "";
                        break;
                }
            }

            p.LastActivityAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
            return (p, true);
        }
    }

    public (SessionPresence? User, bool Removed) Remove(string userId)
    {
        lock (_lock)
        {
            if (!_users.Remove(userId, out var p))
            {
                return (null, false);
            }

            _order.Remove(userId);
            return (p, true);
        }
    }

    /// <summary>Everybody who is here, in the order in which they came.</summary>
    public Dictionary<string, object?> GetSyncPayload()
    {
        lock (_lock)
        {
            return new Dictionary<string, object?>
            {
                ["type"] = "presence_sync",
                ["users"] = _order.Select(id => (object)_users[id].ToDict()).ToList(),
                ["config"] = new Dictionary<string, object?>
                {
                    ["auto_transfer_idle_s"] = 30,
                    ["keystroke_queue"] = "display",
                },

                // The reference leaves it out, and its page then takes the control mark off
                // whoever has it each time somebody joins.
                ["owner_id"] = _users.Values.FirstOrDefault(user => user.IsOwner)?.UserId,
            };
        }
    }
}

/// <summary>
/// DeckMux presence + control-transfer service (Python DeckMuxPresence / Go deckmux.DeckMuxPresence).
/// Somebody is present for as long as one of their connections is open, however still they
/// sit and however many tabs they have. What a session keeps goes with the last connection.
/// </summary>
public sealed class DeckMuxPresence
{
    private readonly IDeckMuxBroadcaster _hub;
    private readonly object _gate = new();
    private readonly Dictionary<string, Session> _sessions = new(StringComparer.Ordinal);

    /// <summary>What a connection without a login is called, for as long as it is one.</summary>
    private readonly ConditionalWeakTable<object, string> _anonymous = [];
    private readonly Func<string> _mint;

    /// <summary>Who is in a session, and whose each open connection is.</summary>
    private sealed class Session
    {
        public PresenceStore Store { get; } = new();

        public Dictionary<object, string> Connections { get; } = new(ReferenceEqualityComparer.Instance);
    }

    private static readonly string[] PresenceUpdateFields =
    {
        "scroll_line", "scroll_range", "total_lines", "selection", "pin", "typing", "cols", "rows",
    };

    internal Func<string, Dictionary<string, object?>>? Options { get; init; }

    public DeckMuxPresence(IDeckMuxBroadcaster hub)
        : this(hub, () => Guid.NewGuid().ToString("N"))
    {
    }

    internal DeckMuxPresence(IDeckMuxBroadcaster hub, Func<string> mint)
    {
        _hub = hub;
        _mint = mint;
    }

    /// <summary>Who is in a session, or null when nobody is.</summary>
    public PresenceStore? GetStore(string workerId)
    {
        lock (_gate) return _sessions.GetValueOrDefault(workerId)?.Store;
    }

    /// <param name="workerId">The session.</param>
    /// <param name="ws">The connection.</param>
    /// <param name="role">What it may do there.</param>
    /// <param name="who">Who logged in, null for a connection that nobody is known behind.</param>
    /// <param name="ct">Ends the wait for the others to be told.</param>
    public async Task<Dictionary<string, object?>> OnBrowserConnectAsync(
        string workerId, object ws, string role, Principal? who = null, CancellationToken ct = default)
    {
        Dictionary<string, object?> sync;
        string userId;
        bool company;
        lock (_gate)
        {
            if (!_sessions.TryGetValue(workerId, out var session)) _sessions[workerId] = session = new Session();
            var store = session.Store;
            userId = who?.Identity ?? _anonymous.GetValue(ws, _ => _mint());
            session.Connections[ws] = userId;
            if (store.TryGet(userId, out var present))
            {
                present!.Role = role; // another tab of theirs: what they hold and where they look stays
            }
            else
            {
                var name = who?.Name ?? IdentityNames.GenerateName(userId);
                store.Add(userId, name, IdentityNames.GenerateColor(userId, store.TakenColors()), role, IdentityNames.GenerateInitials(name));
            }

            sync = store.GetSyncPayload();
            if (Options != null) sync["config"] = Options(workerId);
            company = store.Count > 1;
        }

        if (company) await _hub.BroadcastAsync(workerId, sync, ct).ConfigureAwait(false);

        // Only this browser is told that it is this person. The list does not say so: whoever
        // has another tab open already is not the last one of it.
        return new(sync) { ["your_id"] = userId };
    }

    /// <summary>A connection has ended. The others are told once it was somebody's last.</summary>
    public async Task OnBrowserDisconnectAsync(string workerId, object ws, CancellationToken ct = default)
    {
        string? userId;
        lock (_gate)
        {
            if (!_sessions.TryGetValue(workerId, out var session)
                || !session.Connections.Remove(ws, out userId)
                || session.Connections.ContainsValue(userId))
            {
                return;
            }

            session.Store.Remove(userId);
            if (session.Connections.Count == 0) _sessions.Remove(workerId);
        }

        var leave = new Dictionary<string, object?> { ["type"] = "presence_leave", ["user_id"] = userId };
        await _hub.BroadcastAsync(workerId, leave, ct).ConfigureAwait(false);
    }

    public async Task HandleMessageAsync(
        string workerId, object ws, Dictionary<string, object?> msg, CancellationToken ct = default)
    {
        var msgType = msg.TryGetValue("type", out var t) ? t?.ToString() : null;
        PresenceStore store;
        string? userId;
        lock (_gate)
        {
            if (!_sessions.TryGetValue(workerId, out var session) || !session.Connections.TryGetValue(ws, out userId)) return;
            store = session.Store;
        }

        switch (msgType)
        {
            case "presence_update":
            {
                var fields = new Dictionary<string, object?>();
                foreach (var k in PresenceUpdateFields)
                {
                    if (msg.TryGetValue(k, out var v))
                    {
                        fields[k] = v;
                    }
                }

                var (user, ok) = store.Update(userId, fields);
                if (!ok || user is null)
                {
                    return;
                }

                var updateMsg = user.ToDict();
                updateMsg["type"] = "presence_update";
                await _hub.BroadcastAsync(workerId, updateMsg, ct).ConfigureAwait(false);
                break;
            }
            case "control_request":
            {
                var owner = store.GetOwner();
                if (owner is null)
                {
                    store.SetOwner(userId);
                    await _hub.BroadcastAsync(
                        workerId,
                        new Dictionary<string, object?>
                        {
                            ["type"] = "control_transfer",
                            ["from_user_id"] = "",
                            ["to_user_id"] = userId,
                            ["reason"] = "handover",
                            ["queued_keys"] = "",
                        },
                        ct).ConfigureAwait(false);
                }
                else if (owner.UserId == userId)
                {
                    store.ClearOwner();
                    await _hub.BroadcastAsync(
                        workerId,
                        new Dictionary<string, object?>
                        {
                            ["type"] = "control_transfer",
                            ["from_user_id"] = userId,
                            ["to_user_id"] = "",
                            ["reason"] = "handover",
                            ["queued_keys"] = "",
                        },
                        ct).ConfigureAwait(false);
                }

                // else: another owner — ignore
                break;
            }
        }
    }
}
