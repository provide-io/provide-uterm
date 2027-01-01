//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text.Json;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Patterns;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

// UtermServer: hijack REST handlers plus auth/validation and JSON body helpers.
public sealed partial class UtermServer
{
    /// <summary>
    /// Optional behaviour a client cannot otherwise tell apart from an older
    /// server, listed in a ready <c>/api/health</c> answer (port of
    /// SERVER_FEATURES). <c>viewers.revoke.subject</c>: the viewer-revoke route
    /// honours a <c>{"subject": ...}</c> body; a server without it ignores the
    /// body and revokes every share viewer of the session, so a caller must not
    /// send one blind. <c>sessions.previous</c>: a captured session that has ended can be
    /// read, and with <c>sessions.previous.owner</c> an admin can give it an owner; listed
    /// only where such sessions are kept.
    /// </summary>
    internal static IReadOnlyList<string> ServerFeatures(UtermServerConfig config)
    {
        var features = new List<string> { "viewers.revoke.subject" };
        if (config.SessionPersistence.PersistCapture) features.Add("sessions.capture.persist");
        if (config.SessionPersistence.PreviousKeepDays > 0)
            features.AddRange(["sessions.previous", "sessions.previous.owner"]);
        if (config.Pam.CaptureSocketMode == 432) features.Add("capture.socket_mode");
        if (config.Pam.Mode == "capture")
        {
            if (config.Pam.CaptureOwner is "pam_user" or "hook")
                features.Add($"sessions.capture.owner.{config.Pam.CaptureOwner}");
            features.AddRange(["capture.input", "sessions.capture.adopt"]);
        }
        return features;
    }

    private IResult HandleHealth()
    {
        if (!_ready)
        {
            return Results.Json(new
            {
                status = "starting",
                ok = false,
                ready = false,
                service = "uterm-server",
            }, statusCode: 503);
        }

        var uptime = Math.Round((_clock.Wall() - _startTime) * 100) / 100;
        var active = _deps.Registry.ListWithDefinitions().Count;
        return Results.Json(new
        {
            status = "ok",
            ok = true,
            ready = true,
            service = "uterm-server",
            version = _deps.Version,
            uptime_s = uptime,
            active_sessions = active,
            control_plane_backend = ControlPlaneBackend,
            features = ServerFeatures(_deps.Config),
        });
    }

    private string ControlPlaneBackend =>
        string.IsNullOrEmpty(_deps.Config.ControlPlane.Backend) ? "memory" : _deps.Config.ControlPlane.Backend;

    /// <summary>What is there after a restart, and what is not.</summary>
    private IResult HandleDurability()
    {
        // Without a gateway there are no registered SSH keys, kept or not.
        string[] keys = _gateways is null ? [] : ["ssh_keys"];
        var keeps = ControlPlaneBackend == "sqlite";
        string[] kept = keeps ? ["resume_tokens", .. keys] : [];
        string[] lost =
        [
            "tunnel_tokens", "webhook_registrations", "fanout_groups", "approvals", "leases",
            "live_session_arbitration", "session_registry_runtime_state", .. keeps ? [] : keys,
        ];
        return Results.Json(new
        {
            control_plane_backend = ControlPlaneBackend,
            durable_state = kept,
            process_local_state = lost,
            ha_safe = false,
            notes = new[]
            {
                "SQLite mode persists only the resume-token store" + (keys.Length > 0 ? " and the registered SSH keys." : "."),
                "Session records, approvals, and hijack leases are in-memory and are lost on restart.",
                "Tunnel tokens, webhook registrations, and fan-out groups remain process-local.",
                "Run one active instance of this server.",
            },
        });
    }

    private const int LongestOwner = 200;

    /// <summary>How long a lease is asked for, in seconds.</summary>
    private static (int Value, IResult? Refusal) LeaseSeconds(Dictionary<string, JsonElement> body) =>
        WholeNumberWithin(body, "lease_s", 90, 1, 14_400);

    private async Task<IResult> HandleHijackAcquire(HttpContext ctx, string workerId)
    {
        if (!WorkerPathId(workerId)) return DetailError(422, "invalid worker_id");
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.hijack").ConfigureAwait(false);
        if (authError is not null) return authError;
        var (body, unreadable) = await ReadBody(ctx, mayBeMissing: true).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (body.ContainsKey("owner") && NameRefusal(body, "owner", LongestOwner) is { } badOwner) return badOwner;
        var owner = Str(body, "owner", "operator");
        var (leaseS, badLease) = LeaseSeconds(body);
        if (badLease is not null) return badLease;

        var clientId = ctx.Connection.RemoteIpAddress?.ToString() ?? "unknown";
        if (!_deps.Hub.AllowRestAcquireFor(clientId))
        {
            _deps.Hub.Metric("rest_acquire_rate_limited_total", 1);
            _deps.Hub.EmitTelemetry(
                "rate_limit.triggered",
                workerId,
                metadata: new Dictionary<string, object?> { ["client_id"] = clientId, ["limit_type"] = "rest_acquire" }
            );
            return BridgeError(429, "rate_limited");
        }

        await _deps.Hub.CleanupExpiredHijackAsync(workerId, ctx.RequestAborted).ConfigureAwait(false);

        var hijackId = NewHijackId();
        var wallNow = _clock.Wall();
        var monoNow = _clock.Monotonic();
        var (ok, reason) = await _deps.Hub.TryAcquireRestHijackAsync(
                workerId, owner, leaseS, hijackId, monoNow, p.Identity, ctx.RequestAborted)
            .ConfigureAwait(false);
        if (!ok)
        {
            return BridgeError(409, AcquireErrorMessage(reason));
        }

        _deps.Hub.Metric("hijack_acquires_total", 1);
        _deps.Hub.AppendEventData(workerId, "hijack_acquired", new Dictionary<string, object?>
        {
            ["hijack_id"] = hijackId,
            ["owner"] = owner,
            ["lease_s"] = leaseS,
        });
        await _deps.Hub.BroadcastHijackStateAsync(workerId, ctx.RequestAborted).ConfigureAwait(false);
        await EndWithTheRightAsync(ctx, workerId, hijackId).ConfigureAwait(false);

        return Results.Json(new
        {
            ok = true,
            worker_id = workerId,
            hijack_id = hijackId,
            lease_expires_at = wallNow + leaseS,
            owner,
        }, JsonOpts);
    }

    private async Task<IResult> HandleHijackHeartbeat(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return err!;
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.hijack").ConfigureAwait(false);
        if (authError is not null) return authError;

        var (body, unreadable) = await ReadBody(ctx, mayBeMissing: true).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        var (leaseS, badLease) = LeaseSeconds(body);
        if (badLease is not null) return badLease;
        var hs = _deps.Hub.GetRestSession(workerId, hijackId);
        if (hs is null) return BridgeError(404, "Invalid or expired hijack session.");

        var newExpires = _deps.Hub.ExtendHijackLease(workerId, hijackId, hs.Owner, leaseS, _clock.Monotonic());
        if (newExpires is null) return BridgeError(404, "Invalid or expired hijack session.");
        CarryOver(ctx, workerId, hijackId);

        _deps.Hub.AppendEventData(workerId, "hijack_heartbeat", new Dictionary<string, object?>
        {
            ["hijack_id"] = hijackId,
            ["lease_s"] = leaseS,
        });
        await _deps.Hub.BroadcastHijackStateAsync(workerId, ctx.RequestAborted).ConfigureAwait(false);
        return Results.Json(new
        {
            ok = true,
            worker_id = workerId,
            hijack_id = hijackId,
            lease_expires_at = _clock.Wall() + leaseS,
        }, JsonOpts);
    }

    /// <summary>The body of a hijack send: what to type, and what the screen must show first.</summary>
    private sealed record HijackSendRequest(
        string Keys, string? ExpectPromptId, string? ExpectRegex, int TimeoutMs, int PollIntervalMs)
    {
        private const int MaxPromptIdLength = 200;
        private const int MaxKeysLength = 10_000;

        /// <summary>The request, or the refusal of a body that asks for nothing.</summary>
        internal static (HijackSendRequest? Request, IResult? Refusal) Read(Dictionary<string, JsonElement> body)
        {
            if (!body.TryGetValue("keys", out var keys) || keys.ValueKind != JsonValueKind.String)
            {
                return (null, DetailError(422, "keys must be a string"));
            }

            if (CodePoints.Count(keys.GetString()!) > MaxKeysLength)
            {
                return (null, TooLong("keys", MaxKeysLength));
            }

            var (promptId, badPrompt) = OptionalText(body, "expect_prompt_id", MaxPromptIdLength);
            var (regex, badRegex) = OptionalText(body, "expect_regex", BoundedPattern.MaxExpectedLength);
            var (timeoutMs, badTimeout) = WholeNumberWithin(body, "timeout_ms", 2_000, 100, 30_000);
            var (pollMs, badPoll) = WholeNumberWithin(body, "poll_interval_ms", 120, 50, 5_000);
            return (badPrompt ?? badRegex ?? badTimeout ?? badPoll) is { } refusal
                ? (null, refusal)
                : (new HijackSendRequest(keys.GetString()!, promptId, regex, timeoutMs, pollMs), null);
        }
    }

    private async Task<IResult> HandleHijackSend(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return err!;
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.hijack").ConfigureAwait(false);
        if (authError is not null) return authError;

        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        var (request, unusable) = HijackSendRequest.Read(body);
        if (request is null) return unusable!;
        if (!AllowRestWrite(ctx, workerId, "rest_send", "rest_send_rate_limited_total", out var limited))
        {
            return limited!;
        }

        if (_deps.Hub.GetRestSession(workerId, hijackId) is not { LeaseExpiresAt: var leaseExpiresAt })
        {
            return BridgeError(404, "Invalid or expired hijack session.");
        }

        var given = request.Keys;
        if (given.Length == 0) return BridgeError(400, "keys must not be empty.");
        var length = CodePoints.Count(given);
        if (length > _deps.Hub.MaxInputChars)
        {
            return BridgeError(400, $"keys too long: {length} > {_deps.Hub.MaxInputChars}");
        }

        var (reason, snapshot) = await _deps.Hub.Polling.WaitForGuardAsync(
            workerId, request.ExpectPromptId, request.ExpectRegex, request.TimeoutMs, request.PollIntervalMs, ctx.RequestAborted)
            .ConfigureAwait(false);
        var promptId = snapshot is null ? null : Hub.MessageRouter.PromptId(snapshot);
        if (reason is not null)
        {
            return Results.Json(new { error = reason, current_prompt_id = promptId }, statusCode: 409);
        }

        var (keys, answer) = await AdmitRestInputAsync(p, workerId, hijackId, given, ctx.RequestAborted).ConfigureAwait(false);
        if (answer is not null) return answer;

        // The lease is looked at again here and holds until the keys are delivered: it
        // may have ended while the prompt was waited for.
        (var ok, reason) = await _deps.Hub.Conn.SendRestInputAsync(workerId, hijackId, keys, ctx.RequestAborted)
            .ConfigureAwait(false);
        if (!ok)
        {
            return reason == "invalid_hijack"
                ? BridgeError(404, "Invalid or expired hijack session.")
                : BridgeError(409, "No worker connected for this session.");
        }

        CarryOver(ctx, workerId, hijackId);
        _deps.Hub.AppendEventData(workerId, "hijack_send", new Dictionary<string, object?>
        {
            ["hijack_id"] = hijackId,
            ["keys"] = TermHub.LoggedKeys(keys),
            ["expect_prompt_id"] = request.ExpectPromptId,
            ["expect_regex"] = request.ExpectRegex,
        });

        // A heartbeat may have extended the lease meanwhile.
        leaseExpiresAt = _deps.Hub.GetRestSession(workerId, hijackId)?.LeaseExpiresAt ?? leaseExpiresAt;
        return Results.Json(new Dictionary<string, object?>
        {
            ["ok"] = true,
            ["worker_id"] = workerId,
            ["hijack_id"] = hijackId,
            ["sent"] = keys,
            ["matched_prompt_id"] = promptId,
            ["lease_expires_at"] = _clock.Wall() + (leaseExpiresAt - _clock.Monotonic()),
        }, JsonOpts);
    }

    private async Task<IResult> HandleHijackStep(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return err!;
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.hijack").ConfigureAwait(false);
        if (authError is not null) return authError;

        // Step is a write into a hijacked worker, so it is metered like one, and
        // it spends the *send* budget rather than a budget of its own — the
        // reference charges `allow_rest_send_for` from the step route
        // (bridge/routes/rest.py:429), as does Go (server/bridge_rest2.go:97).
        // The refusal is still counted under step's own name.
        if (!AllowRestWrite(ctx, workerId, "rest_step", "rest_step_rate_limited_total", out var limited))
        {
            return limited!;
        }

        var (sent, reason, freshExpires) = await _deps.Hub.Conn.SendRestControlAsync(
            workerId, hijackId, new Dictionary<string, object?>
        {
            ["type"] = "control",
            ["action"] = "step",
            ["owner"] = _deps.Hub.GetRestSession(workerId, hijackId)?.Owner,
            ["lease_s"] = 0,
            ["ts"] = _clock.Wall(),
        }, ctx.RequestAborted).ConfigureAwait(false);
        if (!sent)
        {
            return reason switch
            {
                "invalid_hijack" => BridgeError(404, "Invalid or expired hijack session."),
                HijackLeaseManager.TunnelNotStepped => BridgeError(409, reason),
                _ => BridgeError(409, "No worker connected for this session."),
            };
        }

        CarryOver(ctx, workerId, hijackId);
        _deps.Hub.AppendEventData(workerId, "hijack_step", new Dictionary<string, object?>
        {
            ["hijack_id"] = hijackId,
        });
        _deps.Hub.Metric("hijack_steps_total", 1);
        var leaseExpiresAt = _clock.Wall() + (freshExpires!.Value - _clock.Monotonic());
        return Results.Json(new
        {
            ok = true,
            worker_id = workerId,
            hijack_id = hijackId,
            lease_expires_at = leaseExpiresAt,
        }, JsonOpts);
    }

    private async Task<IResult> HandleHijackRelease(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return err!;
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.hijack").ConfigureAwait(false);
        if (authError is not null) return authError;

        // Only the principal who acquired the lease, the session's owner or an
        // admin may drop it, not every operator of the session who has its id.
        if (_deps.Hub.GetRestSession(workerId, hijackId) is { AcquiredBy: { } holder }
            && holder != p.Identity
            && !(_deps.Registry.TryGetDefinition(workerId, out var def) && ManagesSession(p, def)))
        {
            return BridgeError(403, "Not the lease owner.");
        }

        return await EndLeaseAsync(workerId, hijackId, ctx.RequestAborted).ConfigureAwait(false)
            ? Results.Json(new { ok = true, worker_id = workerId, hijack_id = hijackId }, JsonOpts)
            : BridgeError(404, "Invalid or expired hijack session.");
    }

    /// <summary>
    /// Take a lease back that was taken over HTTP, and let the worker go on unless somebody else
    /// holds it: by whoever releases it, or with the right to it. False if it had ended.
    /// </summary>
    private async Task<bool> EndLeaseAsync(string workerId, string hijackId, CancellationToken cancellationToken)
    {
        var owner = _deps.Hub.GetRestSession(workerId, hijackId)?.Owner;
        var (released, _) = await _deps.Hub.ReleaseRestHijackAsync(workerId, hijackId, cancellationToken).ConfigureAwait(false);
        if (!released) return false;
        _deps.Hub.AppendEventData(workerId, "hijack_released", new Dictionary<string, object?>
        {
            ["hijack_id"] = hijackId,
            ["owner"] = owner,
        });
        _deps.Hub.EmitTelemetry("hijack.released", workerId, metadata: new Dictionary<string, object?> { ["hijack_type"] = "rest" });
        await _deps.Hub.BroadcastHijackStateAsync(workerId, cancellationToken).ConfigureAwait(false);
        return true;
    }

    /// <summary>
    /// The screen as it is now: one that this lease has not read yet, for which it waits
    /// up to <c>wait_ms</c>. No screen when none comes in that time.
    /// </summary>
    private async Task<IResult> HandleHijackSnapshot(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return err!;
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.read").ConfigureAwait(false);
        if (authError is not null) return authError;
        var (waitMs, refusal) = QueryWithin(ctx, "wait_ms", 1500, 50, 10_000);
        if (refusal is not null) return refusal;
        if (_deps.Hub.GetRestSession(workerId, hijackId) is not { } lease)
        {
            return BridgeError(404, "Invalid or expired hijack session.");
        }

        var snap = await _deps.Hub.Polling.WaitForSnapshotAsync(workerId, waitMs, lease.LastServedEventSeq, ctx.RequestAborted)
            .ConfigureAwait(false);
        if (snap is not null) lease.LastServedEventSeq = (int)snap["event_seq"]!;
        // Holding the lease grants input, not a way around the output policy.
        snap = await _deps.Hub.ShownToAsync(snap, ReadsOutput(workerId, p), ctx.RequestAborted).ConfigureAwait(false);
        return Results.Json(new Dictionary<string, object?>
        {
            ["ok"] = true,
            ["worker_id"] = workerId,
            ["hijack_id"] = hijackId,
            ["snapshot"] = snap,
            ["prompt_id"] = snap is null ? null : Hub.MessageRouter.PromptId(snap),
            // Read now: it may have been extended during the wait.
            ["lease_expires_at"] = _clock.Wall() + (lease.LeaseExpiresAt - _clock.Monotonic()),
        }, JsonOpts);
    }

    private async Task<IResult> HandleHijackEvents(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return err!;
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.read").ConfigureAwait(false);
        if (authError is not null) return authError;
        var (after, badAfter) = QueryWithin(ctx, "after_seq", 0, 0);
        var (limit, badLimit) = QueryWithin(ctx, "limit", 200, 1, 2000);
        if ((badAfter ?? badLimit) is { } refusal) return refusal;
        if (_deps.Hub.GetRestSession(workerId, hijackId) is null)
        {
            return BridgeError(404, "Invalid or expired hijack session.");
        }

        var events = await _deps.Hub.GetRecentEventsForAsync(
            ReadsOutput(workerId, p), limit, after, OnlyWatches(workerId, p), ctx.RequestAborted).ConfigureAwait(false);
        return Results.Json(new { ok = true, events }, JsonOpts);
    }

    private async Task<IResult> HandleInputMode(HttpContext ctx, string workerId)
    {
        if (!WorkerPathId(workerId)) return DetailError(422, "invalid worker_id");
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.mode").ConfigureAwait(false);
        if (authError is not null) return authError;
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        var mode = Str(body, "input_mode");
        if (mode is not (InputModes.Open or InputModes.Hijack)) return DetailError(422, "input_mode must be 'open' or 'hijack'");
        if (ExternalSession(workerId)) mode = InputModes.Hijack;
        var (ok, reason) = await _deps.Hub.Router.SetInputModeAsync(workerId, mode, ctx.RequestAborted).ConfigureAwait(false);
        if (!ok) return InputModeError(reason);
        return Results.Json(new { ok = true, worker_id = workerId, input_mode = mode }, JsonOpts);
    }

    /// <summary>
    /// The reference's words for a refused mode change
    /// (<c>bridge/routes/rest_workerctl.py:62-69</c>): 404 when no worker is
    /// registered, 409 for the one refusal the hub makes on its own — a switch
    /// to <c>open</c> under a live lease — and both in the hub routes'
    /// <c>error</c> envelope rather than the <c>detail</c> one.
    /// </summary>
    private static IResult InputModeError(string reason) => reason switch
    {
        "no_worker" => BridgeError(404, "No worker registered."),
        _ => BridgeError(409, "Cannot switch to open while hijack is active."),
    };

    private async Task<IResult> HandleDisconnectWorker(HttpContext ctx, string workerId)
    {
        if (!WorkerPathId(workerId)) return DetailError(422, "invalid worker_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        // The hub knows workers that no session describes, which are for an admin of the whole server.
        if (!_deps.Authz.IsSystemAdmin(p))
        {
            var admin = _deps.Authz.IsAdmin(p);
            if (admin && !TryKnownSession(p, workerId, out _))
            {
                TellDenied(p, workerId, 404, "unknown_session");
                return UnknownSession(workerId);
            }

            if (!admin || TenantOf(workerId) != p.TenantId)
            {
                TellDenied(p, workerId, 403, "admin_required");
                return DetailError(403, "admin role required");
            }
        }

        var ok = _deps.Hub.Conn.DisconnectWorker(workerId);
        return Results.Json(new { ok, worker_id = workerId }, JsonOpts);
    }

    /// <summary>
    /// The second gate of every <c>/worker/{id}/...</c> route, in the order
    /// the reference mounts them: <c>_require_authenticated</c> first
    /// (<see cref="RefuseStrangers"/>), then <c>_require_hub_route_authz</c>
    /// (<c>app/routes_wiring.py:47-50</c>). The order is the point. A caller who
    /// presented no credential is nobody and is told so (401) before any session
    /// is looked up; only a caller the server did authenticate can be told they
    /// hold the wrong role (403). Deciding both at once would let an
    /// unauthenticated caller read session state out of which refusal they got.
    /// </summary>
    private async Task<(Principal Principal, IResult? Error)> RequireHubAuthz(
        HttpContext ctx, string workerId, string capability)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        return AuthorizeHub(p, workerId, capability, out var error) ? (p, null) : (p, error);
    }

    private bool AuthorizeHub(Principal p, string workerId, string capability, out IResult? error)
    {
        if (!TryKnownSession(p, workerId, out var def))
        {
            // A worker nobody registered is absent, and absent is what the
            // caller is told — in the session routes' `detail` envelope, and
            // calling it a session even here, because that is what the
            // reference's hub authz says (app/hub_authz.py:108-110). It has no
            // ad-hoc arm: a worker with no SessionDefinition has no visibility
            // policy to consult, so there is nothing to authorize against. The
            // arm this port used to have auto-registered the worker for any
            // admin, which turned "does not exist" into "exists, nobody home"
            // (409) and let a typo'd worker id mint a session.
            TellDenied(p, workerId, 404, "unknown_session");
            error = UnknownSession(workerId);
            return false;
        }

        if (capability == "session.read")
        {
            if (!_deps.Authz.CanReadSession(p, def))
            {
                TellDenied(p, workerId, 403, "read_denied");
                error = DetailError(403, "insufficient privileges");
                return false;
            }
        }
        else if (!_deps.Authz.CanDriveSession(p, def, capability))
        {
            // For hijack on public sessions owned by admin, also allow operators that own the session.
            TellDenied(p, workerId, 403, "mutate_denied");
            error = DetailError(403, "insufficient privileges");
            return false;
        }

        error = null;
        return true;
    }

    private static bool ValidateIds(string workerId, string hijackId, out IResult? error)
    {
        if (!WorkerPathId(workerId))
        {
            error = DetailError(422, "invalid worker_id");
            return false;
        }

        if (!HijackIdPattern.IsMatch(hijackId))
        {
            error = DetailError(422, "invalid hijack_id");
            return false;
        }

        error = null;
        return true;
    }

    private static IResult DetailError(int status, string detail) =>
        Results.Json(new { detail }, statusCode: status);

    /// <summary>
    /// The REST send budget, charged for every route that writes to a hijacked
    /// worker (<c>send</c> and <c>step</c>), with a per-route counter name.
    ///
    /// Called after authn/authz and before the lease lookup, which is the order
    /// the reference mounts it (bridge/routes/rest.py:345, :429 — both precede
    /// <c>get_rest_session</c>). The position is observable: an over-budget
    /// request for a lease nobody holds answers 429, not 404, so a caller
    /// cannot enumerate lease ids on somebody else's budget.
    /// </summary>
    private bool AllowRestWrite(HttpContext ctx, string workerId, string limitType, string metric, out IResult? error)
    {
        var clientId = ctx.Connection.RemoteIpAddress?.ToString() ?? "unknown";
        if (_deps.Hub.AllowRestSendFor(clientId))
        {
            error = null;
            return true;
        }

        _deps.Hub.Metric(metric, 1);
        _deps.Hub.EmitTelemetry(
            "rate_limit.triggered",
            workerId,
            metadata: new Dictionary<string, object?> { ["client_id"] = clientId, ["limit_type"] = limitType }
        );
        error = BridgeError(429, "rate_limited");
        return false;
    }

    /// <summary>
    /// The lease routes' refusal envelope: the <c>error</c> key and nothing
    /// else, exactly as the reference writes it
    /// (<c>bridge/routes/rest.py</c>, every <c>JSONResponse({"error": ...})</c>).
    /// The success bodies of those same routes do carry <c>ok: true</c> — that
    /// is the flag a client branches on before it types into somebody's
    /// terminal. Repeating it as <c>ok: false</c> on a refusal invents a second
    /// envelope that no reference client reads and that conformance/live
    /// scenarios 006/007 pin against.
    /// </summary>
    private static IResult BridgeError(int status, string error) =>
        Results.Json(new { error }, statusCode: status);

    // The reference's wording for each acquire refusal, verbatim
    // (bridge/routes/rest.py:213-217 error_msgs).
    private static string AcquireErrorMessage(string reason) => reason switch
    {
        "no_worker" => "No worker connected for this session.",
        "open_mode" => "Hijack not available in open input mode.",
        "already_hijacked" => "Worker is already hijacked.",
        _ => reason,
    };

    private static string NewHijackId() =>
        Convert.ToHexString(RandomNumberGenerator.GetBytes(8)).ToLowerInvariant();
}
