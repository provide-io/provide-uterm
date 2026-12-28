//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Audit;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Server;

/// <summary>A request that carries a pass.</summary>
/// <param name="Authorization">Every <c>Authorization</c> header of it.</param>
/// <param name="HasOtherCredentials">Whether a cookie or an API key came with it.</param>
/// <param name="Door">The door it knocks at, by the <c>act</c> that opens it; null away from the doors.</param>
/// <param name="SessionId">The session behind that door, where there is one.</param>
/// <param name="Peer">Who sent it: the gateway, or whatever is in front of this server.</param>
internal sealed record Knock(IReadOnlyList<string> Authorization, bool HasOtherCredentials, string? Door, string? SessionId, string Peer);

/// <summary>Nothing is opened. Whoever asked is told no more than the status.</summary>
internal sealed class KnockRefusedException(int status) : Exception(Answers[status])
{
    private static readonly Dictionary<int, string> Answers = new()
    {
        [401] = "authentication required",
        [429] = "too many requests",
        [503] = "the server has just started: try again in a moment",
    };

    public int Status { get; } = status;
}

/// <summary>A person who came in through a gateway.</summary>
internal sealed class GatewayLogin(GatewayPass said, SshKeyRecord record, string role)
{
    internal GatewayPass Said { get; } = said;

    internal SshKeyRecord Record { get; } = record;

    internal string Role { get; } = role;

    internal Principal Principal { get; } = new()
    {
        SubjectId = record.SubjectId,
        TenantId = record.TenantId,
        Roles = StringSet.Of(role),
        Scopes = StringSet.Of("*"),
        Claims = new() { ["gateway"] = said.Gateway, ["ssh_key"] = record.Fingerprint },
        Gateway = said.Gateway,
    };
}

/// <summary>
/// Lets in the people who come through the configured SSH gateways, and out again. The
/// gateway's pass says which key was used; who that is, and what they may do, is looked up
/// here. Port of <c>server/gateway_login.py</c>; the design is in <c>docs/decisions/ard-ssh-gateway-login.md</c>.
/// </summary>
internal sealed class GatewayLogins
{
    /// <summary>
    /// An application close code: the key that opened this socket opens it no more. 4403 echoes
    /// HTTP 403, and tells a gateway not to connect again.
    /// </summary>
    internal const int KeyEndedCloseCode = 4403;

    /// <summary>How many times a second each gateway may ask.</summary>
    internal const int LookupsPerS = 100;

    /// <summary>How often the keys of the open sockets are looked up again.</summary>
    internal static readonly TimeSpan RecheckEvery = TimeSpan.FromSeconds(0.5);

    private const string RoleChanged = "role_changed";
    private const string Unchecked = "unchecked";

    // What the person at the other end is told when their connection ends.
    private static readonly Dictionary<string, string> Ended = new()
    {
        [SshKeys.Unknown] = "this SSH key was removed",
        [SshKeys.Expired] = "this SSH key has expired",
        [SshKeys.Idle] = "sign in to the web page to use this SSH key again",
        [RoleChanged] = "your role has changed: connect again",
        [Unchecked] = "this SSH key cannot be checked at the moment",
    };

    private readonly IClock _clock;
    private readonly AuditTrail _audit;
    private readonly Func<string, string?> _sessionTenant;
    private readonly Action<string, string> _log;
    private readonly Dictionary<string, bool> _mayBringAdmins;
    private readonly PassVerifier _verifier;
    private readonly Dictionary<GatewayLogin, Visit> _open = [];
    private readonly Patience _patience;

    internal GatewayLogins(
        UtermServerConfig config, IEngine plane, IClock clock, AuditTrail audit, Func<string, string?> sessionTenant, Action<string, string> log)
    {
        var auth = config.Auth;
        (_clock, _audit, _sessionTenant, _log) = (clock, audit, sessionTenant, log);
        Keys = new SshKeys(plane, auth.SshKeyMaxIdleDays, clock);
        _patience = new Patience(clock);
        _mayBringAdmins = auth.Gateways.ToDictionary(gateway => gateway.Id, gateway => gateway.AllowAdmin);
        var buckets = auth.Gateways.ToDictionary(gateway => gateway.Id, _ => new TokenBucket(LookupsPerS, clock: clock));
        _verifier = new PassVerifier(
            auth.Gateways.ToDictionary(gateway => gateway.Id, gateway => GatewayRules.LoadKey(gateway.PublicKey)),
            GatewayPass.AudienceOf(config.Server.PublicBaseUrl),
            auth.ClockSkewSeconds,
            clock.Wall(),
            gateway => buckets[gateway].Allow(),
            new UsedPasses());
    }

    internal SshKeys Keys { get; }

    /// <summary>
    /// Refuse a server that could not keep what it promises a gateway. A pass names the server
    /// it is for, so the server has to know its own address for certain; and a key that is
    /// forgotten at a restart is one that could be registered again by somebody else.
    /// </summary>
    internal static void Require(UtermServerConfig config)
    {
        if (config.Auth.Gateways.Count == 0) return;
        if (!config.Server.NamesPublicAddress)
        {
            throw new ArgumentException(
                "auth.gateways needs server.public_base_url written out: a gateway's pass names the server "
                + "it is for (--host and --port replace the address by one that is made up)");
        }

        string origin;
        try
        {
            origin = GatewayPass.AudienceOf(config.Server.PublicBaseUrl);
        }
        catch (FormatException unread)
        {
            throw new ArgumentException($"auth.gateways: server.public_base_url {unread.Message}");
        }

        if (!GatewayPass.IsSafeOrigin(origin))
        {
            throw new ArgumentException("auth.gateways needs server.public_base_url to be https, unless its host is loopback");
        }

        if (StartupAuth.IsLoopback(config.Server.Host)) return;
        var plane = config.ControlPlane;
        if (plane.Backend != "sqlite" || SqliteEngine.ResolveDatabasePath(plane.DatabaseUrl ?? "") == ":memory:")
        {
            throw new ArgumentException(
                "auth.gateways on a non-loopback bind needs control_plane.backend='sqlite' with a "
                + "control_plane.database_url on disk: registered keys must survive a restart");
        }
    }

    /// <summary>
    /// Who knocks; null at the door <c>key</c> for a key that opens nothing. Anything else that
    /// is refused throws, after it was written to the audit trail why.
    /// </summary>
    /// <exception cref="KnockRefusedException">Nothing is opened.</exception>
    internal async Task<GatewayLogin?> AdmitAsync(Knock knock)
    {
        var said = Verified(knock);
        var (record, refused) = await Keys.LookUpAsync(said.Fingerprint, use: said.Act == GatewayPass.ActOpen).ConfigureAwait(false);
        if (refused is not null)
        {
            Audit("gateway.refused", said, record, knock.Peer, ("reason", refused));
            return said.Act == GatewayPass.ActKey ? null : throw new KnockRefusedException((int)HttpStatusCode.Unauthorized);
        }

        var login = new GatewayLogin(said, record!, RoleOf(said.Gateway, record!));
        if (said.Act != GatewayPass.ActKey) Audit("gateway.login", said, record, knock.Peer, ("role", login.Role));
        return login;
    }

    private GatewayPass Verified(Knock knock)
    {
        try
        {
            // Away from the doors it is not even read: whatever it says, it opens nothing.
            return knock.Door is { } act
                ? _verifier.Verify(knock.Authorization, knock.HasOtherCredentials, act, knock.SessionId, _clock.Wall())
                : throw new PassRefusedException("no_door");
        }
        catch (PassRefusedException refused)
        {
            Audit("gateway.refused", refused.Said, null, knock.Peer, ("reason", refused.Message));
            throw new KnockRefusedException(refused.Status);
        }
    }

    private string RoleOf(string gateway, SshKeyRecord record) =>
        _mayBringAdmins[gateway] ? record.Role : SshKeys.LowerRole(record.Role, "operator");

    /// <summary>Write <paramref name="action"/> down. What <paramref name="said"/> holds was signed by its gateway, or it is null.</summary>
    private void Audit(string action, GatewayPass? said, SshKeyRecord? record, string peer, (string Name, object? Value) more)
    {
        var detail = new Dictionary<string, object?> { [more.Name] = more.Value };
        if (said is not null)
        {
            detail["gateway"] = said.Gateway;
            detail["fingerprint"] = said.Fingerprint;
            detail["address"] = said.Address;
            detail["act"] = said.Act;
        }

        var sessionId = said?.SessionId ?? "";
        _audit.Record(action, record?.SubjectId ?? "", sessionId, peer, detail, record?.TenantId, _sessionTenant(sessionId));
    }

    /// <summary>Watch the key of <paramref name="login"/>, with which <paramref name="visit"/> was opened, until that is over.</summary>
    internal void Opened(GatewayLogin login, Visit visit)
    {
        lock (_open) _open[login] = visit;
        visit.Over.Register(() => Take(login));
    }

    private Visit? Take(GatewayLogin login)
    {
        lock (_open) return _open.Remove(login, out var visit) ? visit : null;
    }

    private List<GatewayLogin> OpenWith(string? fingerprint = null)
    {
        lock (_open) return [.. _open.Keys.Where(login => fingerprint is null || login.Record.Fingerprint == fingerprint)];
    }

    /// <summary>End what was opened with keys that would not open it now: with all of them, or with the one.</summary>
    internal async Task RecheckAsync(string? fingerprint = null)
    {
        var logins = OpenWith(fingerprint);
        if (logins.Count == 0) return;
        var records = await Keys.LookUpAllAsync(logins.Select(login => login.Record.Fingerprint).Distinct()).ConfigureAwait(false);
        foreach (var login in logins)
        {
            if (WhyEnded(login, records.GetValueOrDefault(login.Record.Fingerprint)) is { } why) End(login, why);
        }
    }

    private void End(GatewayLogin login, string why)
    {
        if (Take(login) is not { } visit) return;
        visit.Finish(new End(KeyEndedCloseCode, Ended[why]));
        Audit("gateway.closed", login.Said, login.Record, "", ("reason", why));
    }

    private string? WhyEnded(GatewayLogin login, SshKeyRecord? record)
    {
        var was = login.Record;

        // One that was removed and registered again is another key.
        if (record is not null && (record.CreatedAt, record.TenantId, record.SubjectId) != (was.CreatedAt, was.TenantId, was.SubjectId)) record = null;
        return Keys.WhyRefused(record) ?? (RoleOf(login.Said.Gateway, record!) == login.Role ? null : RoleChanged);
    }

    /// <summary>
    /// Look the keys of the open sockets up again; how long to wait until the next time. Keys
    /// that cannot be looked up have not ended, but not for ever.
    /// </summary>
    internal async Task<TimeSpan> LookAsync()
    {
        try
        {
            await RecheckAsync().ConfigureAwait(false);
            _patience.Answered();
            return RecheckEvery;
        }
        catch (Exception error)
        {
            var left = _patience.Pause();
            _log("error", $"gateway_recheck_failed again_in_s={left} error={error.Message}");
            if (left is not { } seconds)
            {
                foreach (var login in OpenWith()) End(login, Unchecked);
                return RecheckEvery;
            }

            return TimeSpan.FromSeconds(seconds);
        }
    }
}
