//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Security.Cryptography;
using System.Text;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Thread-safe, bounded, single-use in-memory login ticket store.
/// Parity with Python <c>provide.uterm.server.login_tickets.LoginTicketStore</c>.
/// </summary>
public sealed class LoginTicketStore
{
    public const double DefaultTicketTtlS = 120.0;
    public const int DefaultMaxTickets = 256;

    private sealed record TicketEntry(string Ticket, byte[] TicketBytes, string Token, double ExpiresAt);

    private readonly double _ttlS;
    private readonly int _maxEntries;
    private readonly IClock _clock;
    private readonly object _gate = new();
    private readonly List<TicketEntry> _entries = new();

    public LoginTicketStore(
        double ttlS = DefaultTicketTtlS,
        int maxEntries = DefaultMaxTickets,
        IClock? clock = null)
    {
        if (!double.IsFinite(ttlS) || ttlS <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(ttlS), "ttl_s must be positive");
        }

        if (maxEntries < 1)
        {
            throw new ArgumentOutOfRangeException(nameof(maxEntries), "max_entries must be >= 1");
        }

        _ttlS = ttlS;
        _maxEntries = maxEntries;
        _clock = clock ?? new RealClock();
    }

    public double TtlS => _ttlS;

    public int Count
    {
        get
        {
            lock (_gate)
            {
                PurgeExpiredLocked(_clock.Monotonic());
                return _entries.Count;
            }
        }
    }

    /// <summary>Issue a fresh single-use ticket bound to <paramref name="token"/>.</summary>
    public string Issue(string token)
    {
        var clean = (token ?? "").Trim();
        if (clean.Length == 0)
        {
            throw new ArgumentException("token must be non-empty", nameof(token));
        }

        var now = _clock.Monotonic();
        var ticket = Convert.ToBase64String(RandomNumberGenerator.GetBytes(32))
            .TrimEnd('=')
            .Replace('+', '-')
            .Replace('/', '_');
        var ticketBytes = Encoding.UTF8.GetBytes(ticket);

        lock (_gate)
        {
            PurgeExpiredLocked(now);
            while (_entries.Count >= _maxEntries)
            {
                _entries.RemoveAt(0);
            }

            _entries.Add(new TicketEntry(ticket, ticketBytes, clean, now + _ttlS));
        }

        return ticket;
    }

    /// <summary>Atomically validate (constant-time) and consume <paramref name="candidate"/>.</summary>
    public string? Consume(string? candidate)
    {
        var clean = (candidate ?? "").Trim();
        if (clean.Length == 0)
        {
            return null;
        }

        var candidateBytes = Encoding.UTF8.GetBytes(clean);
        var now = _clock.Monotonic();

        lock (_gate)
        {
            PurgeExpiredLocked(now);
            var matchedIndex = -1;
            for (var i = 0; i < _entries.Count; i++)
            {
                if (CryptographicOperations.FixedTimeEquals(_entries[i].TicketBytes, candidateBytes))
                {
                    matchedIndex = i;
                }
            }

            if (matchedIndex < 0)
            {
                return null;
            }

            var entry = _entries[matchedIndex];
            _entries.RemoveAt(matchedIndex);
            return entry.Token;
        }
    }

    private void PurgeExpiredLocked(double now)
    {
        for (var i = _entries.Count - 1; i >= 0; i--)
        {
            if (_entries[i].ExpiresAt <= now)
            {
                _entries.RemoveAt(i);
            }
        }
    }
}

/// <summary>Loopback validation helpers for one-time login ticket exchange.</summary>
public static class LoginTickets
{
    /// <summary>Return true iff <paramref name="host"/> is a loopback IP address (or <c>localhost</c>).</summary>
    public static bool IsLoopbackPeer(string? host)
    {
        var text = (host ?? "").Trim().ToLowerInvariant();
        if (text.Length == 0)
        {
            return false;
        }

        if (text == "localhost")
        {
            return true;
        }

        if (text.Length >= 2 && text[0] == '[' && text[^1] == ']')
        {
            text = text[1..^1];
        }

        if (!IPAddress.TryParse(text, out var addr))
        {
            return false;
        }

        return IsLoopbackAddress(addr);
    }

    /// <summary>True iff the direct TCP peer is loopback and no forwarding headers are set.</summary>
    public static bool IsLoopbackRequest(HttpContext context)
    {
        if (HasNonEmptyHeader(context.Request.Headers, "X-Forwarded-For") ||
            HasNonEmptyHeader(context.Request.Headers, "Forwarded"))
        {
            return false;
        }

        var remote = context.Connection.RemoteIpAddress;
        return remote is not null && IsLoopbackAddress(remote);
    }

    private static bool IsLoopbackAddress(IPAddress addr)
    {
        if (IPAddress.IsLoopback(addr))
        {
            return true;
        }

        return addr.IsIPv4MappedToIPv6 && IPAddress.IsLoopback(addr.MapToIPv4());
    }

    private static bool HasNonEmptyHeader(IHeaderDictionary headers, string name) =>
        headers.TryGetValue(name, out var values) && !string.IsNullOrEmpty(values.ToString());
}

/// <summary>
/// Intercepts <c>GET {app_path}/?ticket=...</c> (and <c>GET {app_path}?ticket=...</c>)
/// before route authentication runs, exchanging the one-time ticket for an HttpOnly cookie.
/// </summary>
public sealed class LoopbackTicketMiddleware
{
    private readonly RequestDelegate _next;
    private readonly LoginTicketStore _store;
    private readonly UtermServerConfig _config;
    private readonly HashSet<string> _matchPaths;

    public LoopbackTicketMiddleware(
        RequestDelegate next,
        LoginTicketStore store,
        UtermServerConfig config)
    {
        _next = next;
        _store = store;
        _config = config;
        var prefix = UiPaths.MountPrefix(config.Ui.AppPath, "/app");
        _matchPaths = new HashSet<string>(StringComparer.Ordinal)
        {
            string.IsNullOrEmpty(prefix) ? "/" : prefix,
            string.IsNullOrEmpty(prefix) ? "/" : prefix + "/",
        };
    }

    public async Task InvokeAsync(HttpContext context)
    {
        if (HttpMethods.IsGet(context.Request.Method))
        {
            var path = context.Request.Path.Value ?? "";
            if (_matchPaths.Contains(path) && context.Request.Query.ContainsKey("ticket"))
            {
                var ticket = context.Request.Query["ticket"].FirstOrDefault() ?? "";
                var result = UtermServer.CreateTicketExchangeResult(context, ticket, _store, _config);
                await result.ExecuteAsync(context).ConfigureAwait(false);
                return;
            }
        }

        await _next(context).ConfigureAwait(false);
    }
}
