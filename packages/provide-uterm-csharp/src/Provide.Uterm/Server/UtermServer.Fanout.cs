//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Fanout;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>Fan-out group REST (Go routes_fanout.go).</summary>
public sealed partial class UtermServer
{
    private void MapFanoutRoutes(WebApplication app)
    {
        app.MapPost("/api/fanout/groups", (Delegate)HandleFanoutCreate);
        app.MapGet("/api/fanout/groups", (Delegate)HandleFanoutList);
        app.MapDelete("/api/fanout/groups/{groupId}", (Delegate)HandleFanoutDelete);
        app.MapPost("/api/fanout/groups/{groupId}/send", (Delegate)HandleFanoutSend);
        app.MapPost("/api/fanout/groups/{groupId}/grants", (Delegate)HandleFanoutGrant);
    }

    private Fanout.Controller EnsureFanout()
    {
        if (_deps.Fanout is not null) return _deps.Fanout;
        // One publication-safe default for every concurrent first request.
        return _lazyFanout.Value;
    }

    private Fanout.Controller CreateDefaultFanout() =>
        new(FanoutHubFor(_deps.Hub), new ControllerConfig
        {
            Authorizer = new ServerFanoutAuthorizer(_deps.Registry, _deps.Authz),
            AcceptanceTimeout = _deps.Hub.BrowserSendTimeout,
            PolicyGate = ServerFactory.PolicyWebhook(_deps.Config) is { } policy ? new WebhookFanoutPolicyGate(policy) : null,
        });

    private readonly Lazy<Fanout.Controller> _lazyFanout;

    private sealed class ServerFanoutAuthorizer : IFanoutAuthorizer
    {
        private readonly ISessionRegistry _registry;
        private readonly Provide.Uterm.ServerAuth.AuthorizationService _authz;

        public ServerFanoutAuthorizer(ISessionRegistry registry, Provide.Uterm.ServerAuth.AuthorizationService authz)
        {
            _registry = registry;
            _authz = authz;
        }

        public bool IsGlobalAdmin(Provide.Uterm.ServerAuth.Principal principal) => _authz.IsAdmin(principal);

        public bool CanReadMember(Provide.Uterm.ServerAuth.Principal principal, string workerId) =>
            _registry.TryGetDefinition(workerId, out var definition) && CanType(_authz, principal, definition);
    }

    /// <summary>Whether a group of <paramref name="principal"/>'s may type in the session. To watch a public one is not enough.</summary>
    private static bool CanType(AuthorizationService authz, Principal principal, SessionDefinition session) =>
        authz.Belongs(principal, session) && authz.CanReadSession(principal, session);

    private async Task<(Provide.Uterm.ServerAuth.Principal Principal, IResult? Error)> RequireFanoutAdmin(HttpContext ctx)
    {
        var principal = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(principal)) return (principal, BridgeError(403, "admin role required"));
        return (principal, null);
    }

    internal static IFanoutHub FanoutHubFor(Hub.TermHub hub) => new HubFanoutAdapter(hub);

    private sealed class HubFanoutAdapter : IFanoutHub
    {
        /// <summary>How long a held fan-out waits for its approval, whatever the policy answers, as in the reference.</summary>
        private const int ApprovalTimeoutS = 300;

        /// <summary>How much of a held command its event shows.</summary>
        private const int ShownCommandChars = 500;

        private readonly Hub.TermHub _hub;
        public HubFanoutAdapter(Hub.TermHub hub) => _hub = hub;

        public async Task<bool> SendWorkerAsync(
            string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default)
        {
            var dict = msg is Dictionary<string, object?> d
                ? d
                : msg.ToDictionary(kv => kv.Key, kv => kv.Value);
            var (ok, _) = await _hub.SendWorkerAsync(workerId, dict, ct).ConfigureAwait(false);
            return ok;
        }

        public Task BroadcastAsync(
            string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default)
        {
            var dict = msg is Dictionary<string, object?> d
                ? d
                : msg.ToDictionary(kv => kv.Key, kv => kv.Value);
            return _hub.Conn.BroadcastToBrowsersAsync(workerId, dict, ct);
        }

        public string? TenantOf(string workerId) => _hub.TenantOf(workerId);

        public IFanoutOutputSubscription SubscribeOutput(string workerId)
        {
            var (subscription, unsubscribe) = _hub.OperationBus.Watch(workerId, ["term", "snapshot"]);
            return new HubOutputSubscription(subscription, unsubscribe);
        }

        public async Task<string> ShownToAsync(string workerId, string output, Principal reader, CancellationToken ct) =>
            await _hub.RedactorForAsync(ContextOf(_hub, workerId, reader, "output"), ct).ConfigureAwait(false) is { } redactor
                ? redactor.Redact(output)
                : output;

        public async Task<string?> HoldAsync(
            string groupId, IReadOnlyList<string> members, string command, Principal submitter,
            Func<CancellationToken, Task<Hub.ApprovalDelivery>> release, CancellationToken ct)
        {
            var now = _hub.Clock.Wall();
            var approval = new Hub.ApprovalRequest
            {
                Id = Guid.NewGuid().ToString("N"),
                WorkerId = "group:" + groupId,
                SubmitterId = submitter.SubjectId,
                SubmitterTenantId = submitter.TenantId,
                Command = command,
                CreatedAt = now,
                ExpiresAt = now + ApprovalTimeoutS,
                GroupId = groupId,
                IsFanout = true,
                Release = release,
                WorkerIds = members,
            };
            _hub.Approvals.Add(approval);
            var shown = Hub.CodePoints.First(Hub.TermHub.WithoutSecrets(command), ShownCommandChars);
            // A group has no events of its own; those of the sessions it would type
            // in are what somebody who decides about them reads.
            foreach (var member in members)
            {
                _hub.AppendEventData(member, "terminal.fanout.hold", new()
                {
                    ["group_id"] = groupId,
                    ["command"] = shown,
                    ["request_id"] = approval.Id,
                    ["principal"] = submitter.SubjectId,
                });
            }

            await _hub.AnnounceFanoutHoldAsync(approval, ct).ConfigureAwait(false);
            return approval.Id;
        }

        private sealed class HubOutputSubscription : IFanoutOutputSubscription
        {
            private readonly Hub.EventBus.Subscription _subscription;
            private readonly Action _unsubscribe;

            public HubOutputSubscription(Hub.EventBus.Subscription subscription, Action unsubscribe)
            {
                _subscription = subscription;
                _unsubscribe = unsubscribe;
            }

            public int Pending => _subscription.Channel.Reader.Count;

            public async ValueTask<FanoutOutputEvent?> ReadAsync(CancellationToken ct)
            {
                var item = await _subscription.Channel.Reader.ReadAsync(ct).ConfigureAwait(false);
                if (item is null) return null;
                var type = item.TryGetValue("type", out var typeValue) ? typeValue?.ToString() ?? "" : "";
                var text = "";
                if (item.TryGetValue("data", out var dataValue) && dataValue is Dictionary<string, object?> data)
                {
                    var key = type == "term" ? "data" : "screen";
                    if (data.TryGetValue(key, out var textValue)) text = textValue?.ToString() ?? "";
                }
                return new FanoutOutputEvent(type, text);
            }

            public ValueTask DisposeAsync()
            {
                _unsubscribe();
                return ValueTask.CompletedTask;
            }
        }
    }

    private static List<string> StringList(JsonElement el)
    {
        var outList = new List<string>();
        if (el.ValueKind != JsonValueKind.Array) return outList;
        foreach (var item in el.EnumerateArray())
        {
            if (item.ValueKind == JsonValueKind.String) outList.Add(item.GetString()!);
        }

        return outList;
    }

    /// <summary>The longest group name, and the longest subject a group is shared with, in characters.</summary>
    private const int LongestFanoutName = 200;
    private const int LongestGrantee = 1024;

    /// <summary>Whether a session may have this id: letters and digits of any script, <c>_</c> and <c>-</c>.</summary>
    internal static bool IsSessionId(string id) =>
        id.Length > 0
        && System.Text.Encoding.UTF8.GetByteCount(id) <= MaxSessionIdBytes
        && id.EnumerateRunes().All(rune => rune.Value is '_' or '-' || System.Text.Rune.IsLetter(rune)
            // Not a number that is no digit, such as a half.
            || System.Text.Rune.GetUnicodeCategory(rune) is System.Globalization.UnicodeCategory.DecimalDigitNumber or System.Globalization.UnicodeCategory.LetterNumber);

    private async Task<IResult> HandleFanoutCreate(HttpContext ctx)
    {
        var (p, authError) = await RequireFanoutAdmin(ctx).ConfigureAwait(false);
        if (authError is not null) return authError;
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (StringListRefusal(body, "worker_ids") is { } badMembers) return badMembers;
        var workerIds = body.TryGetValue("worker_ids", out var w) ? StringList(w) : new List<string>();
        if (!workerIds.All(IsSessionId)) return DetailError(422, "worker_ids must be a list of session ids");
        // No route adds one later.
        if (workerIds.Count == 0) return Missing("worker_ids");
        if (NameRefusal(body, "name", LongestFanoutName) is { } badName) return badName;
        var name = Str(body, "name");
        var mode = "parallel";
        if (body.TryGetValue("mode", out var named))
        {
            mode = named.ValueKind == JsonValueKind.String ? named.GetString()! : "";
            if (mode is not ("parallel" or "sequential")) return DetailError(422, "mode must be parallel or sequential");
        }

        if (body.TryGetValue("stop_on_first_error", out var stop) && stop.ValueKind is not (JsonValueKind.True or JsonValueKind.False))
        {
            return DetailError(422, "stop_on_first_error must be true or false");
        }

        var hasPattern = body.TryGetValue("error_pattern", out var pattern) && pattern.ValueKind != JsonValueKind.Null;
        if (hasPattern && TextRefusal(body, "error_pattern") is { } badPattern) return badPattern;
        var (quiesceMs, badQuiesce) = Milliseconds(body, "quiesce_ms");
        if (badQuiesce is not null) return badQuiesce;
        var (maxResponseMs, badMax) = Milliseconds(body, "max_response_ms");
        if (badMax is not null) return badMax;
        var (threshold, badThreshold) = Fraction(body, "divergence_threshold");
        if (badThreshold is not null) return badThreshold;

        var fanout = EnsureFanout();
        // A controller that cannot judge access does not get to admit members
        // on the strength of the checks that remain.
        if (!fanout.AuthorizationReady)
        {
            return BridgeError(403, "fan-out authorization is unavailable");
        }

        foreach (var wid in workerIds)
        {
            if (!TryKnownSession(p, wid, out var def))
            {
                if (!_deps.Config.FanoutAllowUnknownMembers)
                {
                    return BridgeError(400, "unknown fan-out session: " + wid);
                }
                continue;
            }
            if (!CanType(_deps.Authz, p, def))
            {
                return BridgeError(403, "forbidden: no read access to session " + wid);
            }
        }

        var group = new Group
        {
            Name = name,
            WorkerIds = workerIds,
            Mode = mode,
            StopOnFirstError = stop.ValueKind == JsonValueKind.True,
            ErrorPattern = hasPattern ? pattern.GetString()! : "",
            QuiesceMs = quiesceMs ?? 500,
            MaxResponseMs = maxResponseMs ?? 10_000,
            DivergenceThreshold = threshold ?? 0.8,
        };
        try
        {
            var groupId = fanout.CreateGroup(group, p.Identity);
            Audit(ctx, "fanout.create_group", p, detail: new() { ["group_id"] = groupId, ["name"] = name });
            return Results.Json(new
            {
                group_id = groupId,
                name,
                session_count = workerIds.Count,
            }, JsonOpts);
        }
        catch (Exception ex)
        {
            return CreateGroupFailure(ex);
        }
    }

    private static readonly Provide.Telemetry.Logger FanoutLog =
        Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.server.fanout");

    /// <summary>
    /// Answers a failed CreateGroup. Only a refusal written for the caller
    /// (<see cref="FanoutGroupRejectedException"/>) is a 400 carrying its
    /// message, as in the reference. Anything else — including a pluggable
    /// store's own <see cref="ArgumentException"/> — is a server fault: logged,
    /// and answered with the reference framework's generic plain-text 500, never
    /// echoed, because its text describes the server (a DSN, a path), not the
    /// request.
    /// </summary>
    internal static IResult CreateGroupFailure(Exception ex)
    {
        if (ex is FanoutGroupRejectedException rejected)
        {
            return BridgeError(400, rejected.Message);
        }

        FanoutLog.Error("fanout_create_group_failed", new Dictionary<string, object?>
        {
            ["error_type"] = ex.GetType().Name,
            ["error"] = ex.Message,
        });
        return Results.Text("Internal Server Error", "text/plain", statusCode: 500);
    }

    private async Task<IResult> HandleFanoutList(HttpContext ctx)
    {
        var (p, authError) = await RequireFanoutAdmin(ctx).ConfigureAwait(false);
        if (authError is not null) return authError;
        var groups = EnsureFanout().ListGroups(p.Identity).Select(g => new
        {
            group_id = g.GroupId,
            name = g.Name,
            session_count = g.WorkerIds.Count,
            mode = g.Mode,
        }).ToList();
        return Results.Json(groups, JsonOpts);
    }

    private async Task<IResult> HandleFanoutDelete(HttpContext ctx, string groupId)
    {
        var (p, authError) = await RequireFanoutAdmin(ctx).ConfigureAwait(false);
        if (authError is not null) return authError;
        var fanout = EnsureFanout();
        var existing = fanout.GetGroup(groupId, p.Identity);
        if (existing is null) return BridgeError(404, "group not found");
        if (!string.Equals(existing.CreatedBy, p.Identity, StringComparison.Ordinal))
        {
            return BridgeError(403, "only the group creator can delete it");
        }

        fanout.DeleteGroup(groupId, p.Identity);
        Audit(ctx, "fanout.delete_group", p, detail: new() { ["group_id"] = groupId });
        return Results.NoContent();
    }

    private async Task<IResult> HandleFanoutSend(HttpContext ctx, string groupId)
    {
        var (p, authError) = await RequireFanoutAdmin(ctx).ConfigureAwait(false);
        if (authError is not null) return authError;
        var fanout = EnsureFanout();
        var group = fanout.GetGroup(groupId, p.Identity);
        if (group is null)
        {
            return BridgeError(404, "group not found");
        }

        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (!body.ContainsKey("data")) return Missing("data");
        if (TextRefusal(body, "data") is { } badData) return badData;
        var (quiesceMs, badQuiesce) = Milliseconds(body, "quiesce_ms");
        if (badQuiesce is not null) return badQuiesce;
        var (maxResponseMs, badMax) = Milliseconds(body, "max_response_ms");
        if (badMax is not null) return badMax;
        var result = await fanout.SendAsync(
            groupId,
            Str(body, "data"),
            p,
            WindowOf(quiesceMs),
            WindowOf(maxResponseMs),
            ctx.RequestAborted).ConfigureAwait(false);
        Audit(ctx, "fanout.send", p, detail: SentTo(groupId, Str(body, "data"), result));
        return Results.Json(FanoutAnswer(result), JsonOpts);
    }

    /// <summary>What the audit log says of a send, by whichever way it came.</summary>
    private static Dictionary<string, object?> SentTo(string groupId, string data, Result result) => new()
    {
        ["group_id"] = groupId, ["send_id"] = result.SendId, ["command"] = AuditedCommand(data),
    };

    private static Dictionary<string, object?> FanoutAnswer(Result result) => new()
    {
        ["group_id"] = result.GroupId,
        ["send_id"] = result.SendId,
        ["command"] = result.Command,
        ["sent_at"] = result.SentAt,
        ["results"] = result.ResultMaps(),
        ["divergent_sessions"] = result.DivergentSessions,
        ["failed_sessions"] = result.FailedSessions,
        ["error"] = result.Error,
        ["approval_required"] = result.ApprovalId is not null,
        ["approval_id"] = result.ApprovalId,
    };

    /// <summary>
    /// A browser's <c>fanout_send</c>: the send route by another way in, and only for an
    /// admin of the whole server, whatever the role in this session.
    /// </summary>
    private async Task BrowserFanoutSendAsync(BrowserWsConn conn, Dictionary<string, object?> frame, CancellationToken ct)
    {
        Task TellAsync(Dictionary<string, object?> answer) =>
            conn.SendTextAsync(ControlChannel.ControlChannelCodec.EncodeControlFrame(answer), ct);
        var principal = conn.Principal;

        // A gateway's pass is good for the session it names, not for a group.
        if (principal.Gateway is not null || !_deps.Authz.IsAdmin(principal))
        {
            await TellAsync(new() { ["type"] = "error", ["message"] = "global admin role required" }).ConfigureAwait(false);
            return;
        }

        if (frame.GetValueOrDefault("group_id", "") is not string groupId)
        {
            await TellAsync(new() { ["type"] = "error", ["message"] = "group_id must be a string" }).ConfigureAwait(false);
            return;
        }

        if (frame.GetValueOrDefault("data", "") is not string data)
        {
            await TellAsync(new() { ["type"] = "error", ["message"] = "data must be a string" }).ConfigureAwait(false);
            return;
        }

        // Nothing is said about a group that is not the caller's.
        var fanout = EnsureFanout();
        if (fanout.GetGroup(groupId, principal.Identity) is null) return;
        var sent = await fanout.SendAsync(groupId, data, principal, ct: ct).ConfigureAwait(false);
        _deps.Audit.Record("fanout.send", principal.SubjectId, detail: SentTo(groupId, data, sent), tenantId: principal.TenantId);
        var answer = FanoutAnswer(sent);
        answer["type"] = "fanout_result";
        await TellAsync(answer).ConfigureAwait(false);
    }

    /// <summary>How a send names its window: 0 is the group's own, so none at all is the shortest there is.</summary>
    private static int WindowOf(int? given) => given is { } ms ? Math.Max(1, ms) : 0;

    private async Task<IResult> HandleFanoutGrant(HttpContext ctx, string groupId)
    {
        var (p, authError) = await RequireFanoutAdmin(ctx).ConfigureAwait(false);
        if (authError is not null) return authError;
        var fanout = EnsureFanout();
        var existing = fanout.GetGroup(groupId, p.Identity);
        if (existing is null) return BridgeError(404, "group not found");
        if (!string.Equals(existing.CreatedBy, p.Identity, StringComparison.Ordinal))
        {
            return BridgeError(403, "only the group creator can grant access");
        }

        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (NameRefusal(body, "grantee", LongestGrantee) is { } badGrantee) return badGrantee;
        var grantee = Str(body, "grantee");
        // Somebody of the creator's own tenant: a name says nothing about another's.
        fanout.GrantAccess(groupId, Principal.IdentityIn(p.TenantId, grantee), p.Identity);
        Audit(ctx, "fanout.grant_access", p, detail: new() { ["group_id"] = groupId, ["grantee"] = grantee });
        return Results.NoContent();
    }
}
