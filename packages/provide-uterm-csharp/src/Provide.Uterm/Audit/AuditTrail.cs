//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.ControlPlane;

namespace Provide.Uterm.Audit;

/// <summary>
/// Where the audited actions of one server go: always to its log, and to the
/// tamper-evident chain if it keeps one (<c>audit.chain_enabled</c>). Python's
/// <c>server/audit.py</c> and <c>resume_audit_chain</c>.
/// </summary>
public sealed partial class AuditTrail
{
    private static readonly Provide.Telemetry.Logger Log = Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.audit");

    private volatile AuditChainFile? _chain;
    private IEngine _controlPlane = new MemoryEngine();

    /// <summary>Hears of every audited action; the log, unless a test listens.</summary>
    internal Action<IReadOnlyDictionary<string, object?>> OnAction { get; init; } = static fields => Log.Info("audit_event", fields);

    /// <summary>Hears what is to be said of the chain itself: a level and a message.</summary>
    internal Action<string, string> OnLog { get; init; } =
        static (level, message) => Log.Log(Provide.Telemetry.Levels.Parse(level), message);

    /// <summary>Wall-clock seconds.</summary>
    internal Func<double> Now { get; init; } = static () => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;

    /// <summary>
    /// <paramref name="text"/> as a log can hold it: the first 32 of the 43 characters of each
    /// key's fingerprint. A whole one looks like a secret, and the logger would write <c>***</c>
    /// in its place.
    /// </summary>
    internal static string LegibleFingerprints(string text) => Fingerprint().Replace(text, "$1...");

    [GeneratedRegex("(SHA256:[A-Za-z0-9+/]{32})[A-Za-z0-9+/]{11}(?![A-Za-z0-9+/])")]
    private static partial Regex Fingerprint();

    /// <summary>
    /// Record an action. It is in the chain, on disk, when this returns; what fails
    /// there is logged and never the caller's problem.
    /// </summary>
    /// <param name="action">Dot-delimited, such as <c>session.create</c>.</param>
    /// <param name="principal">Who did it.</param>
    /// <param name="sessionId">The session or tunnel it was done to, if any.</param>
    /// <param name="sourceIp">Where the request came from.</param>
    /// <param name="detail">What else there is to say.</param>
    /// <param name="tenantId">The tenant of who did it, if any.</param>
    /// <param name="sessionTenantId">The tenant of the session, if any.</param>
    public void Record(
        string action, string principal = "", string sessionId = "", string sourceIp = "", IReadOnlyDictionary<string, object?>? detail = null,
        string? tenantId = null, string? sessionTenantId = null)
    {
        OnAction(new Dictionary<string, object?>
        {
            ["action"] = action,
            ["principal"] = principal,
            ["tenant_id"] = tenantId,
            ["session_id"] = sessionId,
            ["session_tenant_id"] = sessionTenantId,
            ["source_ip"] = sourceIp,
            ["detail"] = (detail ?? new Dictionary<string, object?>())
                .ToDictionary(item => item.Key, item => item.Value is string text ? LegibleFingerprints(text) : item.Value),
        });
        try
        {
            _chain?.Append(action, principal, sessionId, sourceIp, detail, tenantId, sessionTenantId);
        }
        catch (Exception error)
        {
            OnLog("error", $"audit_chain_append_failed error={error.GetType().Name}");
        }
    }

    /// <summary>
    /// Check the log at <paramref name="path"/> against the head that was kept of it, and go
    /// on with it. One that was altered or cut raises the alarm, and does not keep the
    /// server from starting: else whoever can damage the file could stop the server.
    /// </summary>
    internal async Task ResumeAsync(string path, IEngine controlPlane, CancellationToken ct = default)
    {
        _controlPlane = controlPlane;
        // A head without records says nothing: a run that audited nothing leaves it
        // behind, along with an empty log or none.
        var kept = await controlPlane.InTransactionAsync(own => own.GetAuditHeadAsync(ct), ct).ConfigureAwait(false) is { Seq: > 0 } head
            ? new AuditChain.ExpectedHead { Seq = head.Seq, Hash = head.RecordHash }
            : null;
        // A record is on disk before its head is kept, so after a crash the log goes on
        // past that head. It has to go through it, though, or records are gone or changed.
        var found = AuditChain.VerifyAuditLog(path, checkpoint: kept);
        var torn = Mend(path, kept, found);
        if (torn is not null)
        {
            OnLog("warn", $"audit_chain_torn_record_cut bytes={torn.Length}: the last run did not shut down cleanly");
            found = AuditChain.VerifyAuditLog(path, checkpoint: kept);
        }

        // Neither a log nor a head of one is a first start.
        if (!found.Ok && (kept is not null || File.Exists(path)))
        {
            OnLog("error", $"audit_chain_integrity_alarm reason={found.Reason} first_bad_seq={found.FirstBadSeq}");
            Record("audit.chain_integrity_alarm", detail: new Dictionary<string, object?>
            {
                ["reason"] = found.Reason, ["first_bad_seq"] = found.FirstBadSeq,
            });
        }

        if (found.Ok && found.HeadSeq > kept?.Seq)
        {
            // No proof of a crash: whoever can write the file can append to it too.
            OnLog("warn",
                $"audit_chain_ahead_of_checkpoint checkpoint_seq={kept.Seq} head_seq={found.HeadSeq}: the last run did not shut down cleanly");
        }

        // From where the file really ends, so that what is added to it verifies.
        _chain = new AuditChainFile(path, found.HeadSeq ?? 0, found.HeadHash ?? AuditChain.GenesisHash) { Now = Now };
        if (torn is not null)
        {
            Record("audit.torn_record_cut", detail: new Dictionary<string, object?> { ["text"] = Encoding.UTF8.GetString(torn) });
        }

        await KeepHeadAsync(ct).ConfigureAwait(false);
    }

    /// <summary>Repair what a crash does to the end of a log; what was cut off, if anything.</summary>
    private byte[]? Mend(string path, AuditChain.ExpectedHead? kept, AuditChain.VerifyResult found)
    {
        if (!File.Exists(path)) return null;
        byte[]? torn = null;
        try
        {
            if (!found.Ok) torn = AuditChainFile.CutTornRecord(path, kept);
            AuditChainFile.EndLastLine(path);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            OnLog("warn", $"audit_chain_not_mended error={error.GetType().Name}");
        }

        return torn;
    }

    /// <summary>
    /// Keep the head of the chain in the control plane, which only ever moves forward,
    /// so that a log that is cut off is known after a restart.
    /// </summary>
    internal async Task KeepHeadAsync(CancellationToken ct = default)
    {
        if (_chain is not { } chain) return;
        try
        {
            var head = chain.Head;
            await _controlPlane.InTransactionAsync(own => own.SetAuditHeadAsync(head.Seq, head.Hash, ct), ct).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            OnLog("error", $"audit_head_checkpoint_error error={error.GetType().Name}");
        }
    }
}
