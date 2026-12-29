//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Buffers;
using System.Text;
using System.Text.Json;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Audit;

/// <summary>
/// The log on disk that the records of one server are chained in: one JSON line
/// each, in a file that only its owner may read.
/// </summary>
/// <param name="path">The log. It is created with its first record.</param>
/// <param name="seq">The number of the last record in it; 0 for none.</param>
/// <param name="lastHash">That record's hash.</param>
internal sealed class AuditChainFile(string path, long seq = 0, string lastHash = AuditChain.GenesisHash)
{
    private const UnixFileMode OwnerOnly = UnixFileMode.UserRead | UnixFileMode.UserWrite;

    private readonly Lock _gate = new();
    private AuditChain.ExpectedHead _head = new() { Seq = seq, Hash = lastHash };

    /// <summary>Where the whole records end, if a part of one is behind them.</summary>
    private long? _tornAt;

    /// <summary>Wall-clock seconds.</summary>
    internal Func<double> Now { get; init; } = static () => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;

    internal Func<long> MonotonicNs { get; init; } = static () => Stopwatch.GetElapsedTime(0).Ticks * TimeSpan.NanosecondsPerTick;

    /// <summary>Opens the log to write; a test's one may fail.</summary>
    internal Func<string, FileStream> Open { get; init; } = OpenLog;

    /// <summary>The last record.</summary>
    internal AuditChain.ExpectedHead Head
    {
        get { lock (_gate) return _head; }
    }

    /// <summary>Write a record behind the last one. It is on disk when this returns.</summary>
    internal void Append(
        string action, string principal = "", string sessionId = "", string sourceIp = "", IReadOnlyDictionary<string, object?>? detail = null,
        string? tenantId = null, string? sessionTenantId = null)
    {
        lock (_gate)
        {
            var record = AsReadBack(new()
            {
                ["seq"] = _head.Seq + 1,
                ["ts"] = Now(),
                ["mono_ns"] = MonotonicNs(),
                ["action"] = action,
                ["principal"] = principal,
                ["tenant_id"] = tenantId,
                ["session_id"] = sessionId,
                ["session_tenant_id"] = sessionTenantId,
                ["source_ip"] = sourceIp,
                ["detail"] = detail ?? new Dictionary<string, object?>(),
                ["prev_hash"] = _head.Hash,
            });
            var hash = AuditChain.ComputeRecordHash(AuditChain.CanonicalPayload(record));
            record["record_hash"] = hash;
            // In this order, which tells the beginning of a record from other text.
            var fields = AuditChain.RecordKeys.Select(key => $"\"{key}\":{Json(record[key])}");
            WriteLine(Encoding.UTF8.GetBytes("{" + string.Join(',', fields) + "}\n"));
            _head = new() { Seq = _head.Seq + 1, Hash = hash };
        }
    }

    /// <summary>
    /// Write one line, durably. Behind half a line no record could be read, so one that
    /// was not written whole is taken back; until it is, nothing is written.
    /// </summary>
    private void WriteLine(byte[] line)
    {
        using var file = Open(path);
        if (_tornAt is { } whole) TakeBack(file, whole);
        var end = file.Seek(0, SeekOrigin.End);
        try
        {
            file.Write(line);
            file.Flush(flushToDisk: true);
        }
        catch (IOException)
        {
            TakeBack(file, end);
            throw;
        }
    }

    private void TakeBack(FileStream file, long end)
    {
        _tornAt = end;
        file.SetLength(end);
        _tornAt = null;
    }

    private static FileStream OpenLog(string path)
    {
        var options = new FileStreamOptions
        {
            Mode = FileMode.OpenOrCreate, Access = FileAccess.Write, Share = FileShare.ReadWrite | FileShare.Delete, BufferSize = 0,
        };
        if (!OperatingSystem.IsWindows()) options.UnixCreateMode = OwnerOnly;
        var file = new FileStream(path, options);
        // Also a log that was there before and that others may read.
        FileIo.FileIo.TrySetUnixFileMode(path, OwnerOnly);
        return file;
    }

    /// <summary>
    /// The fields of a record as whoever reads its line will find them. A detail may
    /// come out of a request, and one record that does not verify breaks the log for
    /// good. So a lone surrogate, which has no UTF-8 form, is replaced, and a detail
    /// that JSON cannot say, or that nests too deep, is written as its text.
    /// </summary>
    private static Dictionary<string, object?> AsReadBack(Dictionary<string, object?> fields)
    {
        try
        {
            return ReadBack(fields);
        }
        catch (Exception unreadable) when (IsUnreadable(unreadable))
        {
            return ReadBack(new(fields) { ["detail"] = new Dictionary<string, object?> { ["unrepresentable"] = TextOf(fields["detail"]) } });
        }
    }

    private static Dictionary<string, object?> ReadBack(Dictionary<string, object?> fields) =>
        AuditChain.ParseLine(Encoding.UTF8.GetString(Encoding.UTF8.GetBytes(Json(fields))))!;

    private static string TextOf(object? detail)
    {
        try
        {
            return CanonicalJson.Serialize(detail);
        }
        catch (Exception unreadable) when (IsUnreadable(unreadable))
        {
            return "it has no JSON form";
        }
    }

    private static bool IsUnreadable(Exception error) =>
        error is JsonException or AuditChain.DuplicateFieldException or ArgumentException or InvalidOperationException;

    private static string Json(object? value) => CanonicalJson.Serialize(value, ensureAscii: false);

    /// <summary>End the last line of a log if it has no line end, so that the next record does not go on with it.</summary>
    internal static void EndLastLine(string path)
    {
        using var file = File.Open(path, FileMode.Open, FileAccess.ReadWrite);
        if (file.Length == 0) return;
        file.Seek(-1, SeekOrigin.End);
        if (file.ReadByte() == '\n') return;
        file.WriteByte((byte)'\n');
        file.Flush(flushToDisk: true);
    }

    /// <summary>
    /// Cut off the record that a crash left half written, and return what there was of
    /// it. That is the beginning of the next record, without a line end, behind records
    /// that verify and go through the <paramref name="checkpoint"/>. Any other log stays
    /// as it is, for what is wrong with it is no crash of ours.
    /// </summary>
    internal static byte[]? CutTornRecord(string path, AuditChain.ExpectedHead? checkpoint)
    {
        var log = File.ReadAllBytes(path);
        var end = Array.LastIndexOf(log, (byte)'\n') + 1;
        var torn = log[end..];
        var whole = AuditChain.VerifyLines(new MemoryStream(log, 0, end), checkpoint: checkpoint);
        var begin = Encoding.ASCII.GetBytes($"{{\"seq\":{(whole.HeadSeq ?? 0) + 1},\"ts\":");
        var common = Math.Min(begin.Length, torn.Length);
        if (common == 0 || !whole.Ok || !torn.AsSpan(0, common).SequenceEqual(begin.AsSpan(0, common)) || IsNoPart(torn)) return null;
        using var file = File.Open(path, FileMode.Open, FileAccess.Write);
        file.SetLength(end);
        file.Flush(flushToDisk: true);
        return torn;
    }

    /// <summary>
    /// Whether a line that begins like a record is not a part of one: it ends the
    /// object it begins with, it nests deeper than a record does, or it holds bytes that
    /// are no UTF-8, but for a last character that was cut.
    /// </summary>
    private static bool IsNoPart(byte[] line)
    {
        for (var at = 0; at < line.Length;)
        {
            if (Rune.DecodeFromUtf8(line.AsSpan(at), out _, out var read) == OperationStatus.InvalidData) return true;
            at += read;
        }

        var (depth, inString) = (0, false);
        for (var i = 0; i < line.Length; i++)
        {
            switch ((char)line[i])
            {
                case '\\' when inString:
                    i++;
                    break;
                case '"':
                    inString = !inString;
                    break;
                case '{' or '[' when !inString:
                    if (++depth > AuditChain.MaxRecordDepth) return true;
                    break;
                case '}' or ']' when !inString:
                    if (--depth == 0) return true;
                    break;
            }
        }

        return false;
    }
}
