//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text.RegularExpressions;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Fanout;

public interface IFanoutHub
{
    Task<bool> SendWorkerAsync(string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default);
    Task BroadcastAsync(string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default);
    IFanoutOutputSubscription SubscribeOutput(string workerId) => EmptyFanoutOutputSubscription.Instance;

    /// <summary>A member's output, as the output policy lets <paramref name="reader"/> see it.</summary>
    Task<string> ShownToAsync(string workerId, string output, Principal reader, CancellationToken ct) => Task.FromResult(output);

    /// <summary>
    /// Asks for an approval of <paramref name="command"/>, on which <paramref name="release"/>
    /// sends it, and tells the sessions in <paramref name="members"/> about it, which
    /// it would type in. Returns the id of the request, or null where nobody can approve.
    /// </summary>
    Task<string?> HoldAsync(
        string groupId, IReadOnlyList<string> members, string command, string submitter,
        Func<CancellationToken, Task<ApprovalDelivery>> release, CancellationToken ct) => Task.FromResult<string?>(null);
}

public interface IFanoutAuthorizer
{
    bool IsGlobalAdmin(Principal principal);
    bool CanReadMember(Principal principal, string workerId);
}

public sealed class FanoutAuthorizationException : InvalidOperationException
{
    public FanoutAuthorizationException(string message) : base(message) { }
    public FanoutAuthorizationException(string message, Exception innerException) : base(message, innerException) { }
}

public interface IGroupStore
{
    void Save(Group group);
    bool TryGet(string groupId, out Group group);
    void Delete(string groupId);
    bool GrantAccess(string groupId, string grantee, string principal);
    IReadOnlyList<Group> ListForPrincipal(string principal);
}

public sealed class InMemoryGroupStore : IGroupStore
{
    private readonly object _lock = new();
    private readonly Dictionary<string, Group> _groups = new();

    public void Save(Group group)
    {
        lock (_lock)
        {
            _groups[group.GroupId] = group.DeepClone();
        }
    }

    public bool TryGet(string groupId, out Group group)
    {
        lock (_lock)
        {
            if (!_groups.TryGetValue(groupId, out var stored))
            {
                group = null!;
                return false;
            }
            group = stored.DeepClone();
            return true;
        }
    }

    public void Delete(string groupId)
    {
        lock (_lock)
        {
            _groups.Remove(groupId);
        }
    }

    public bool GrantAccess(string groupId, string grantee, string principal)
    {
        lock (_lock)
        {
            if (!_groups.TryGetValue(groupId, out var group) || group.CreatedBy != principal)
            {
                return false;
            }
            if (!group.Grants.Contains(grantee)) group.Grants.Add(grantee);
            return true;
        }
    }

    public IReadOnlyList<Group> ListForPrincipal(string principal)
    {
        lock (_lock)
        {
            return _groups.Values
                .Where(g => g.CreatedBy == principal || g.Grants.Contains(principal))
                .Select(g => g.DeepClone())
                .ToList();
        }
    }
}

/// <summary>
/// A group <see cref="Controller.CreateGroup"/> refuses to create: too many
/// members, or an error_pattern that is too long or does not compile. Its
/// message is written for the caller and is safe to return to it, which is what
/// distinguishes it from any other exception that reaches the route (a store's,
/// say) — those are server faults and are not echoed. Port of
/// FanOutGroupRejectedError (the reference raises PromptRegexError for the
/// pattern; both are echoed there). Still an <see cref="ArgumentException"/>,
/// as the refusals were before it existed.
/// </summary>
public sealed class FanoutGroupRejectedException : ArgumentException
{
    public FanoutGroupRejectedException(string message, Exception? inner = null)
        : base(message, inner)
    {
    }
}

public sealed class ControllerConfig
{
    public IGroupStore? Store { get; set; }
    public IFanoutAuthorizer? Authorizer { get; set; }

    /// <summary>Asked about each command before it is sent. Without one every command is allowed.</summary>
    public IFanoutPolicyGate? PolicyGate { get; set; }
    public int MaxGroupSize { get; set; } = 50;

    /// <summary>
    /// How long a member has to accept its input, and its watchers the notice of it. Apart
    /// from the time it has to answer, which starts when it accepted. The reference leaves
    /// the member to the keepalive of its socket and gives each watcher this long.
    /// </summary>
    public TimeSpan AcceptanceTimeout { get; set; } = TimeSpan.FromSeconds(5);
    public Func<string>? IdGen { get; set; }
    public Action<Exception>? LateFaultObserver { get; set; }
}

/// <summary>
/// Fan-out controller: multiplex one operator's input to a group of worker sessions.
/// Port of packages/provide-uterm-go/fanout/controller.go (standard-execution path).
/// </summary>
public sealed partial class Controller
{
    private const int MaxErrorPatternLen = 200;
    private readonly IFanoutHub? _hub;
    private readonly IGroupStore _store;
    private readonly IFanoutAuthorizer? _authorizer;
    private readonly IFanoutPolicyGate? _policyGate;
    private readonly int _maxGroupSize;
    private readonly TimeSpan _acceptanceTimeout;
    private readonly Func<string> _newId;
    private readonly Action<Exception>? _lateFaultObserver;

    public Controller(IFanoutHub? hub = null, ControllerConfig? cfg = null)
    {
        cfg ??= new ControllerConfig();
        _hub = hub;
        _store = cfg.Store ?? new InMemoryGroupStore();
        _authorizer = cfg.Authorizer;
        _policyGate = cfg.PolicyGate;
        _maxGroupSize = cfg.MaxGroupSize <= 0 ? 50 : cfg.MaxGroupSize;
        _acceptanceTimeout = cfg.AcceptanceTimeout;
        _newId = cfg.IdGen ?? NewHexId;
        _lateFaultObserver = cfg.LateFaultObserver;
    }

    /// <summary>
    /// Whether every authorizer the controller needs is wired. A controller
    /// missing one cannot judge access at all, so callers refuse rather than
    /// proceed on whatever the remaining checks happen to allow. The single
    /// <see cref="IFanoutAuthorizer"/> covers both decisions the reference
    /// wires separately (global admin, and resolving a member to judge reads).
    /// </summary>
    public bool AuthorizationReady => _authorizer is not null;

    private static string NewHexId()
    {
        var b = new byte[16];
        RandomNumberGenerator.Fill(b);
        return Convert.ToHexString(b).ToLowerInvariant();
    }

    public string CreateGroup(Group group, string principal)
    {
        if (group.WorkerIds.Count > _maxGroupSize)
        {
            throw new FanoutGroupRejectedException($"Group size {group.WorkerIds.Count} exceeds max {_maxGroupSize}");
        }

        ValidateErrorPattern(group.ErrorPattern);
        if (string.IsNullOrEmpty(group.GroupId))
        {
            group.GroupId = _newId();
        }

        group.CreatedBy = principal;
        if (group.CreatedAt == 0)
        {
            group.CreatedAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
        }

        _store.Save(group);
        return group.GroupId;
    }

    public void DeleteGroup(string groupId, string principal)
    {
        if (AuthorizedGroup(groupId, principal) is not null)
        {
            _store.Delete(groupId);
        }
    }

    public Group? GetGroup(string groupId, string principal) => AuthorizedGroup(groupId, principal);

    public IReadOnlyList<Group> ListGroups(string principal) => _store.ListForPrincipal(principal);

    public void GrantAccess(string groupId, string grantee, string principal)
    {
        _store.GrantAccess(groupId, grantee, principal);
    }

    /// <summary>
    /// Ask the policy, then broadcast input and collect bounded output using the
    /// group's advertised mode. A command the policy holds is sent on its approval.
    /// </summary>
    public Task<Result> SendAsync(
        string groupId,
        string data,
        Principal? principal,
        int quiesceMs = 0,
        int maxResponseMs = 0,
        CancellationToken ct = default) =>
        SendAsync(groupId, data, principal, quiesceMs, maxResponseMs, approved: false, ct);

    private async Task<Result> SendAsync(
        string groupId, string data, Principal? principal, int quiesceMs, int maxResponseMs, bool approved, CancellationToken ct)
    {
        if (principal is null || string.IsNullOrWhiteSpace(principal.SubjectId) ||
            string.Equals(principal.SubjectId, "anonymous", StringComparison.Ordinal))
        {
            throw new FanoutAuthorizationException("fanout requires an authenticated principal");
        }
        if (_authorizer is null)
        {
            throw new FanoutAuthorizationException("fanout member authorizer is unavailable");
        }
        bool isGlobalAdmin;
        try
        {
            isGlobalAdmin = _authorizer.IsGlobalAdmin(principal);
        }
        catch (FanoutAuthorizationException)
        {
            throw;
        }
        catch (Exception error)
        {
            throw new FanoutAuthorizationException("fanout global-admin authorization failed", error);
        }
        if (!isGlobalAdmin)
        {
            throw new FanoutAuthorizationException("fanout requires a global admin principal");
        }
        ct.ThrowIfCancellationRequested();
        var group = AuthorizedGroup(groupId, principal.SubjectId);
        if (group is null)
        {
            return Refusal(groupId, data, "fan-out group not found");
        }
        var allowed = new List<string>();
        var refused = new List<string>();
        try
        {
            foreach (var workerId in group.WorkerIds)
            {
                if (_authorizer.CanReadMember(principal, workerId)) allowed.Add(workerId);
                else refused.Add(workerId);
            }
        }
        catch (FanoutAuthorizationException)
        {
            throw;
        }
        catch (Exception error)
        {
            throw new FanoutAuthorizationException("fanout member authorization failed", error);
        }
        if (await AskPolicyAsync(groupId, allowed, data, principal, quiesceMs, maxResponseMs, approved, ct).ConfigureAwait(false) is { } stopped)
        {
            return stopped;
        }

        var dispatchGroup = CopyGroupWithWorkers(group, allowed);
        var result = await SendGroupAsync(
            dispatchGroup, data, principal, quiesceMs, maxResponseMs, ct).ConfigureAwait(false);
        AddFailures(result, refused);
        return result;
    }

    private async Task<Result> SendGroupAsync(
        Group group,
        string data,
        Principal principal,
        int quiesceMs,
        int maxResponseMs,
        CancellationToken ct)
    {
        var sendId = _newId();
        var sentAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
        var result = new Result
        {
            GroupId = group.GroupId,
            SendId = sendId,
            Command = data,
            SentAt = sentAt,
        };
        if (_hub is null)
        {
            AddFailures(result, group.WorkerIds);
            return result;
        }

        var qMs = quiesceMs > 0 ? quiesceMs : Math.Max(1, group.QuiesceMs);
        var mMs = maxResponseMs > 0 ? maxResponseMs : Math.Max(1, group.MaxResponseMs);
        if (string.Equals(group.Mode, "sequential", StringComparison.Ordinal))
        {
            await SendSequentialAsync(group, result, data, principal, qMs, mMs, ct).ConfigureAwait(false);
        }
        else
        {
            await SendParallelAsync(group, result, data, principal, qMs, mMs, ct).ConfigureAwait(false);
        }

        ApplySuccessfulDivergence(result, group.DivergenceThreshold);
        return result;
    }

    private static Group CopyGroupWithWorkers(Group group, IEnumerable<string> workerIds)
    {
        var copy = group.DeepClone();
        copy.WorkerIds = workerIds.ToList();
        return copy;
    }

    private async Task SendParallelAsync(
        Group group, Result result, string data, Principal principal, int quiesceMs, int maxResponseMs, CancellationToken ct)
    {
        var subscriptions = new IFanoutOutputSubscription?[group.WorkerIds.Count];
        try
        {
            for (var index = 0; index < group.WorkerIds.Count; index++)
            {
                try
                {
                    subscriptions[index] = _hub!.SubscribeOutput(group.WorkerIds[index]);
                }
                catch
                {
                    subscriptions[index] = null;
                }
            }

            // Every member is sent to before any is collected from. After that no
            // member waits for another: one is collected from as soon as it has
            // accepted, or a slow one would use up the response of the rest.
            var sends = group.WorkerIds.Select((wid, index) => subscriptions[index] is null
                ? Task.FromResult(false)
                : DispatchAsync(group, result, wid, data, principal.SubjectId, ct)).ToArray();
            var rows = group.WorkerIds.Select((wid, index) => AnswerAsync(
                wid, sends[index], subscriptions[index], principal, quiesceMs, maxResponseMs, ct)).ToArray();
            result.Results.AddRange(await Task.WhenAll(rows).ConfigureAwait(false));
            result.FailedSessions.AddRange(result.Results.Where(row => !row.Ok).Select(row => row.WorkerId));
        }
        finally
        {
            await Task.WhenAll(subscriptions.Select(subscription =>
                subscription is null ? Task.CompletedTask : DisposeBoundedAsync(subscription))).ConfigureAwait(false);
        }
    }

    private async Task SendSequentialAsync(
        Group group, Result result, string data, Principal principal, int quiesceMs, int maxResponseMs, CancellationToken ct)
    {
        Regex? errorPattern = string.IsNullOrEmpty(group.ErrorPattern)
            ? null
            : new Regex(group.ErrorPattern, RegexOptions.CultureInvariant, TimeSpan.FromSeconds(1));
        for (var index = 0; index < group.WorkerIds.Count; index++)
        {
            var wid = group.WorkerIds[index];
            IFanoutOutputSubscription subscription;
            try
            {
                subscription = _hub!.SubscribeOutput(wid);
            }
            catch
            {
                AddFailures(result, [wid]);
                continue;
            }

            try
            {
                var row = await AnswerAsync(
                    wid, DispatchAsync(group, result, wid, data, principal.SubjectId, ct), subscription, principal, quiesceMs, maxResponseMs, ct)
                    .ConfigureAwait(false);
                var failed = group.StopOnFirstError && errorPattern is not null && errorPattern.IsMatch(row.OutputDelta ?? "");
                result.Results.Add(row);
                if (!row.Ok) result.FailedSessions.Add(wid);
                if (failed)
                {
                    AddFailures(result, group.WorkerIds.Skip(index + 1));
                    return;
                }
            }
            catch (RegexMatchTimeoutException)
            {
                AddFailures(result, [wid]);
            }
            finally
            {
                await DisposeBoundedAsync(subscription).ConfigureAwait(false);
            }
        }
    }

    /// <summary>Tell a member's watchers, then send it the input. False if it did not accept it in time.</summary>
    private async Task<bool> DispatchAsync(
        Group group, Result result, string workerId, string data, string principal, CancellationToken ct)
    {
        try
        {
            await AwaitAcceptanceAsync(
                async token =>
                {
                    await NotifyAsync(group, result, workerId, data, principal, token).ConfigureAwait(false);
                    return true;
                }, ct).ConfigureAwait(false);
        }
        catch when (!ct.IsCancellationRequested)
        {
            // The input does not depend on whether its watchers could be told.
        }

        try
        {
            return await AwaitAcceptanceAsync(
                token => _hub!.SendWorkerAsync(workerId, InputFrame(data, result.SentAt), token), ct).ConfigureAwait(false);
        }
        catch when (!ct.IsCancellationRequested)
        {
            return false;
        }
    }

    /// <summary>What a member answered. Its time to answer starts when it has accepted the input, however long that took.</summary>
    private async Task<SessionResult> AnswerAsync(
        string workerId, Task<bool> dispatch, IFanoutOutputSubscription? subscription, Principal principal, int quiesceMs,
        int maxResponseMs, CancellationToken ct)
    {
        if (!await dispatch.ConfigureAwait(false)) return new SessionResult { WorkerId = workerId, Ok = false };
        try
        {
            var (output, elapsed, cutShort) = await OutputCollector.CollectAsync(
                subscription!, quiesceMs, maxResponseMs, ct).ConfigureAwait(false);
            // The error pattern and the comparison between members see this text too:
            // judged by the output itself, they would tell the sender what its copy hides.
            output = await _hub!.ShownToAsync(workerId, output, principal, ct).ConfigureAwait(false);
            // Delivered to, but still talking when its time ran out. Keep the
            // partial output on the row and report the member as not ok, so the
            // caller cannot read a truncated response as a complete one. Both send
            // paths derive FailedSessions from the row, and the divergence vote
            // already counts only the rows that are ok -- a cut-off transcript
            // compared against complete ones would flag the healthy members.
            return new SessionResult { WorkerId = workerId, Ok = !cutShort, OutputDelta = output, ElapsedMs = elapsed };
        }
        catch when (!ct.IsCancellationRequested)
        {
            return new SessionResult { WorkerId = workerId, Ok = false };
        }
    }

    private Task NotifyAsync(Group group, Result result, string wid, string data, string principal, CancellationToken ct) =>
        _hub!.BroadcastAsync(wid, new Dictionary<string, object?>
        {
            ["type"] = "fanout_input",
            ["group_id"] = group.GroupId,
            ["send_id"] = result.SendId,
            ["command"] = data,
            ["from_principal"] = principal,
        }, ct);

    /// <summary>
    /// Wait for the hub to take a frame, no longer than <see cref="ControllerConfig.AcceptanceTimeout"/>,
    /// even if what it calls ignores its cancellation.
    /// </summary>
    private async Task<bool> AwaitAcceptanceAsync(Func<CancellationToken, Task<bool>> start, CancellationToken ct)
    {
        ct.ThrowIfCancellationRequested();
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(ct);
        deadline.CancelAfter(_acceptanceTimeout);
        var task = start(deadline.Token);
        try
        {
            return await task.WaitAsync(deadline.Token).ConfigureAwait(false);
        }
        finally
        {
            if (!task.IsCompleted) ObserveLateFault(task);
        }
    }

    private async Task DisposeBoundedAsync(IFanoutOutputSubscription subscription)
    {
        Task? task = null;
        try
        {
            task = subscription.DisposeAsync().AsTask();
            await task.WaitAsync(_acceptanceTimeout).ConfigureAwait(false);
        }
        catch
        {
            if (task is { IsCompleted: false }) ObserveLateFault(task);
        }
    }

    private void ObserveLateFault(Task task)
    {
        _ = task.ContinueWith(completed =>
        {
            var aggregate = completed.Exception;
            if (aggregate is null) return;
            try
            {
                _lateFaultObserver?.Invoke(aggregate.InnerExceptions.Count == 1
                    ? aggregate.InnerExceptions[0]
                    : aggregate);
            }
            catch
            {
                // Observation hooks must never create another unobserved fault.
            }
        }, CancellationToken.None, TaskContinuationOptions.OnlyOnFaulted | TaskContinuationOptions.ExecuteSynchronously,
            TaskScheduler.Default);
    }

    private static Dictionary<string, object?> InputFrame(string data, double sentAt) => new()
    {
        ["type"] = "input",
        ["data"] = data,
        ["ts"] = sentAt,
    };

    private static void AddFailures(Result result, IEnumerable<string> workerIds)
    {
        foreach (var wid in workerIds)
        {
            result.Results.Add(new SessionResult { WorkerId = wid, Ok = false });
            result.FailedSessions.Add(wid);
        }
    }

    private static void ApplySuccessfulDivergence(Result result, double threshold)
    {
        var rows = result.Results.Where(row => row.Ok).ToList();
        if (rows.Count == 0) return;
        var flags = Divergence.ComputeDivergence(rows.Select(row => row.OutputDelta ?? "").ToList(), threshold);
        for (var i = 0; i < rows.Count; i++)
        {
            rows[i].Divergent = flags[i];
            if (flags[i]) result.DivergentSessions.Add(rows[i].WorkerId);
        }
    }

    /// <summary>
    /// Flag divergence across collected session outputs for a group send.
    /// </summary>
    public Result FlagDivergence(Result result, Group group)
    {
        var outputs = result.Results.Select(r => r.OutputDelta ?? "").ToList();
        var flags = Divergence.ComputeDivergence(outputs, group.DivergenceThreshold);
        for (var i = 0; i < flags.Length && i < result.Results.Count; i++)
        {
            result.Results[i].Divergent = flags[i];
            if (flags[i])
            {
                result.DivergentSessions.Add(result.Results[i].WorkerId);
            }
        }

        return result;
    }

    private Group? AuthorizedGroup(string groupId, string principal)
    {
        if (!_store.TryGet(groupId, out var g))
        {
            return null;
        }

        if (g.CreatedBy == principal || g.Grants.Contains(principal))
        {
            return g;
        }

        return null;
    }

    private static void ValidateErrorPattern(string pattern)
    {
        if (string.IsNullOrEmpty(pattern))
        {
            return;
        }

        if (pattern.Length > MaxErrorPatternLen)
        {
            throw new FanoutGroupRejectedException($"error_pattern exceeds max length {MaxErrorPatternLen}");
        }

        try
        {
            _ = new Regex(pattern, RegexOptions.Compiled, TimeSpan.FromSeconds(1));
        }
        catch (RegexParseException ex)
        {
            // The parser's own message, as before: it describes the caller's
            // pattern, which is what the reference's PromptRegexError echoes too.
            throw new FanoutGroupRejectedException(ex.Message, ex);
        }
    }
}
