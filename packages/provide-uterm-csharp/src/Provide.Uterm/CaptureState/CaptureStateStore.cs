//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using Provide.Uterm.Platform;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.CaptureState;

/// <summary>
/// The sessions of captured logins that have ended, and what the running ones show, in
/// the files of <c>session_persistence.state_dir</c>. Port of <c>CaptureStateStore</c>.
/// </summary>
internal sealed class CaptureStateStore
{
    /// <summary>The most previous sessions of one owner; one without is counted for the user that its id names.</summary>
    public const int PreviousPerOwner = 20;

    private const int SecondsPerDay = 86400;
    private const string Previous = "previous";

    private readonly string _directory;
    private readonly int _keepDays;
    private readonly int _scrollbackLines;
    private readonly Action<string, string> _log;
    private readonly object _gate = new();

    // The sessions that run, by id, and those that have ended, without their screens.
    private readonly Dictionary<string, CaptureRecord> _records = new(StringComparer.Ordinal);
    private Dictionary<string, CaptureRecord> _previous = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, SemaphoreSlim> _turns = new(StringComparer.Ordinal);

    public CaptureStateStore(string directory, int keepDays, int scrollbackLines, Action<string, string>? log = null)
    {
        _directory = directory;
        _keepDays = keepDays;
        _scrollbackLines = keepDays > 0 ? scrollbackLines : 0;
        _log = log ?? ((_, _) => { });
    }

    /// <summary>The seconds since 1970 now.</summary>
    internal Func<double> Now { get; set; } = () => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;

    private bool Persist { get; init; }
    internal int ScrollbackLines => _scrollbackLines;
    private string LiveDirectory => Path.Combine(_directory, "live");
    private string PreviousDirectory => Path.Combine(_directory, Previous);

    private string PreviousFile(string sessionId) => Path.Combine(PreviousDirectory, sessionId + ".json");

    /// <summary>The store that the settings ask for, or null when they keep nothing.</summary>
    /// <exception cref="ArgumentException">Its directory is not for this user alone.</exception>
    public static CaptureStateStore? For(SessionPersistenceConfig settings, Action<string, string> log)
    {
        if (!settings.PersistCapture && settings.PreviousKeepDays == 0) return null;
        if (OsPlatform.IsWindows) throw new ArgumentException("session_persistence: logins are captured on Unix only");
        try
        {
            RecordFiles.MakeDirectory(settings.StateDir!);
        }
        catch (RecordException unusable)
        {
            throw new ArgumentException($"session_persistence.state_dir {unusable.Message}");
        }

        return new CaptureStateStore(settings.StateDir!, settings.PreviousKeepDays, settings.PreviousScrollbackLines, log) { Persist = settings.PersistCapture };
    }

    /// <summary>Whether this is a session that is kept: one that a login of PAM made.</summary>
    public static bool Tracks(SessionDefinition definition) =>
        definition.ConnectorType == "pty_capture" && CaptureRecord.LoginOf(definition.SessionId) is not null;

    /// <summary>Remember a session that runs. One that is known already stays as it is.</summary>
    public CaptureRecord Track(SessionDefinition definition, string recordingInstance)
    {
        lock (_gate)
        {
            if (_records.TryGetValue(definition.SessionId, out var known)) return known;
            return _records[definition.SessionId] = new CaptureRecord { Definition = definition, RecordingInstance = recordingInstance };
        }
    }

    internal void Adopt(CaptureRecord record)
    {
        lock (_gate) _records.Add(record.SessionId, record);
    }

    internal CaptureRecord? Current(string id)
    {
        lock (_gate) return _records.GetValueOrDefault(id);
    }

    internal Task SaveAsync(string id)
    {
        if (!Persist || Current(id) is null) return Task.CompletedTask;
        return InTurnAsync(id, async () =>
        {
            CaptureRecord? record;
            lock (_gate)
                record = _records.TryGetValue(id, out var now) ? now.With(now.Definition) : null;
            return record is not null && await WriteAsync(record).ConfigureAwait(false);
        });
    }

    /// <summary>What a session shows now, and the rows that have gone off above it.</summary>
    public void KeepScreen(string sessionId, string screen, int cols, int rows, IReadOnlyList<string> scrollback)
    {
        lock (_gate)
        {
            if (!_records.TryGetValue(sessionId, out var record)) return;
            (record.Screen, record.Cols, record.Rows) = (screen, cols, rows);
            record.Scrollback = scrollback.Skip(Math.Max(0, scrollback.Count - _scrollbackLines)).ToList();
            record.SavedAt = Now();
        }
    }

    /// <summary>The session is gone. It is kept as a previous one, if it ever showed anything.</summary>
    public async Task EndAsync(string sessionId)
    {
        await InTurnAsync(sessionId, async () =>
        {
            CaptureRecord? record;
            lock (_gate) _records.Remove(sessionId, out record);
            if (record is null) return false;
            await FinishAsync(record, Now()).ConfigureAwait(false);
            return true;
        }).ConfigureAwait(false);
        _turns.TryRemove(sessionId, out _);
    }

    internal async Task FinishAsync(CaptureRecord record, double endedAt)
    {
        if (_keepDays > 0 && record.Screen is not null && endedAt >= Now() - ((double)_keepDays * SecondsPerDay))
        {
            record.EndedAt = endedAt;
            if (await WriteAsync(record).ConfigureAwait(false)) List(record);
        }

        if (Persist && RecordFiles.Problem(LiveDirectory) is null)
            Delete(Path.Combine(LiveDirectory, record.SessionId + ".json"));
    }

    /// <summary>One at a time for each session, so that no two write its file.</summary>
    private async Task<T> InTurnAsync<T>(string sessionId, Func<Task<T>> work)
    {
        var turn = _turns.GetOrAdd(sessionId, _ => new SemaphoreSlim(1));
        await turn.WaitAsync().ConfigureAwait(false);
        try
        {
            return await work().ConfigureAwait(false);
        }
        finally
        {
            turn.Release();
        }
    }

    /// <summary>Write the record to its file. A file that cannot be written is logged.</summary>
    private Task<bool> WriteAsync(CaptureRecord record) => Task.Run(() =>
    {
        try
        {
            var content = record.ToJson();
            // The rows above the screen can outgrow the file, and the screen matters most.
            if (content.Length > RecordFiles.MaxBytes) content = record.ToJson(withScrollback: false);
            if (content.Length > RecordFiles.MaxBytes) throw new RecordException($"{content.Length} bytes is too large");
            RecordFiles.MakeDirectory(_directory);
            var directory = record.EndedAt is null ? LiveDirectory : PreviousDirectory;
            RecordFiles.MakeDirectory(directory);
            RecordFiles.Write(Path.Combine(directory, record.SessionId + ".json"), content);
            return true;
        }
        catch (Exception unwritten) when (unwritten is IOException or UnauthorizedAccessException or RecordException)
        {
            _log("warning", $"capture_state_write_failed session_id={record.SessionId} error={unwritten.Message}");
            return false;
        }
    });

    /// <summary>Put an ended session on the list, without its screen, and drop its owner's oldest past the limit.</summary>
    private void List(CaptureRecord record)
    {
        lock (_gate)
        {
            _previous[record.SessionId] = record.With(record.Definition, withScreen: false);
            KeepNewestOf(OwnerOf(record));
        }
    }

    /// <summary>
    /// For whom a previous session counts: its owner, or else the user that its id names,
    /// each within the tenant, and never one for the other when they have the same name.
    /// </summary>
    private static (string? Tenant, string? Owner, string? User) OwnerOf(CaptureRecord record) =>
        record.Definition.Owner is { } owner
            ? (record.Definition.TenantId, owner, null)
            : (record.Definition.TenantId, null, CaptureRecord.PamUser(record.SessionId));

    private static IEnumerable<CaptureRecord> NewestFirst(IEnumerable<CaptureRecord> records) =>
        records.OrderByDescending(record => record.EndedAt).ThenBy(record => record.SessionId, StringComparer.Ordinal);

    private void KeepNewestOf((string?, string?, string?) owner)
    {
        foreach (var old in NewestFirst(_previous.Values.Where(record => OwnerOf(record) == owner)).Skip(PreviousPerOwner).ToList())
        {
            Drop(old.SessionId);
        }
    }

    private void Drop(string sessionId)
    {
        _previous.Remove(sessionId);
        Delete(PreviousFile(sessionId));
    }

    private static void Delete(string path)
    {
        try
        {
            File.Delete(path);
        }
        catch (Exception kept) when (kept is IOException or UnauthorizedAccessException)
        {
            // The next start finds it again.
        }
    }

    /// <summary>Read the list of previous sessions from their files. What is no record is left where it is, and logged.</summary>
    public void Load()
    {
        if (_keepDays == 0) return;
        var found = ReadRecords(PreviousDirectory, Previous)
            .ToDictionary(r => r.SessionId, r => r.With(r.Definition, withScreen: false), StringComparer.Ordinal);
        lock (_gate) _previous = found;
        Prune();
    }

    internal IEnumerable<CaptureRecord> LoadLive() => Persist ? ReadRecords(LiveDirectory, "live") : [];

    private IEnumerable<CaptureRecord> ReadRecords(string directory, string kind)
    {
        foreach (var path in Files(directory))
        {
            var name = Path.GetFileName(path);
            if (name.StartsWith(RecordFiles.BeingWritten, StringComparison.Ordinal))
            {
                Delete(path);
                continue;
            }

            if (Path.GetExtension(name) != ".json" || ReadFile(Path.GetFileNameWithoutExtension(name), kind) is not { } record) continue;
            if (record.IgnoredKeys.Count > 0)
            {
                _log("info", $"capture_state_keys_ignored path={path} keys={string.Join(',', record.IgnoredKeys)}");
            }

            yield return record;
        }
    }

    private List<string> Files(string directory)
    {
        var problem = RecordFiles.Problem(directory);
        if (problem == RecordFiles.Missing) return [];
        if (problem is null) return [.. Directory.EnumerateFileSystemEntries(directory).Order(StringComparer.Ordinal)];
        _log("warning", $"capture_state_dir_ignored path={directory} error={problem}");
        return [];
    }

    /// <summary>Remove the previous sessions that have been kept long enough, and each owner's oldest past the limit.</summary>
    public void Prune()
    {
        lock (_gate)
        {
            var oldest = Now() - ((double)_keepDays * SecondsPerDay);
            foreach (var old in _previous.Values.Where(record => record.EndedAt < oldest).ToList()) Drop(old.SessionId);
            foreach (var owner in _previous.Values.Select(OwnerOf).Distinct().ToList()) KeepNewestOf(owner);
        }
    }

    /// <summary>The previous sessions, newest first, without their screens.</summary>
    public IReadOnlyList<CaptureRecord> List()
    {
        lock (_gate) return [.. NewestFirst(_previous.Values)];
    }

    /// <summary>A previous session as the list has it, or null.</summary>
    public CaptureRecord? Find(string sessionId)
    {
        lock (_gate) return _previous.GetValueOrDefault(sessionId);
    }

    /// <summary>A previous session with its screen, or null when there is none, or its file is gone or no longer one.</summary>
    public async Task<CaptureRecord?> ReadAsync(string sessionId) =>
        Find(sessionId) is null ? null : await Task.Run(() => ReadFile(sessionId)).ConfigureAwait(false);

    private CaptureRecord? ReadFile(string sessionId, string kind = Previous)
    {
        var path = kind == Previous ? PreviousFile(sessionId) : Path.Combine(LiveDirectory, sessionId + ".json");
        try
        {
            return CaptureRecord.Parse(RecordFiles.Read(path), sessionId, kind);
        }
        catch (Exception refused) when (refused is RecordException or IOException or UnauthorizedAccessException)
        {
            _log("warning", $"capture_state_file_ignored path={path} error={refused.Message}");
            return null;
        }
    }

    /// <summary>Give a previous session another owner or visibility, in its file and on the list.</summary>
    /// <returns>The session as the list has it now, or null when it is no longer kept.</returns>
    /// <exception cref="RecordException">The file could not be written; everything is as before.</exception>
    public Task<CaptureRecord?> UpdateAsync(string sessionId, Action<SessionDefinition> change) => InTurnAsync(sessionId, async () =>
    {
        if (await ReadAsync(sessionId).ConfigureAwait(false) is not { } record)
        {
            // Nobody can read it any more.
            lock (_gate) _previous.Remove(sessionId);
            return null;
        }

        change(record.Definition);
        if (!await WriteAsync(record).ConfigureAwait(false)) throw new RecordException("not written");
        List(record);
        return Find(sessionId);
    });
}
