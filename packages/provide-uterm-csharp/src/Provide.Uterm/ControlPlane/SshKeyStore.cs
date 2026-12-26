//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.Data.Sqlite;

namespace Provide.Uterm.ControlPlane;

/// <summary>A public key and the person or program it stands for. Times are seconds since 1970, as everywhere here.</summary>
public sealed record SshKeyRecord
{
    public required string Fingerprint { get; init; }
    public required string PublicKey { get; init; }
    public required string KeyType { get; init; }
    public required string Name { get; init; }
    public required string SubjectId { get; init; }
    public string? TenantId { get; init; }
    public required string Role { get; init; }
    public required double CreatedAt { get; init; }
    public required string CreatedBy { get; init; }

    /// <summary>When the subject last signed in in the ordinary way.</summary>
    public required double LastSeenAt { get; init; }
    public double? LastUsedAt { get; init; }

    /// <summary>Only a key that an admin added for somebody has one, and only such a key.</summary>
    public double? ExpiresAt { get; init; }
}

/// <summary>
/// Persistence for the SSH keys that people log in with through a gateway: rows and no more.
/// Tenants, limits and roles are the caller's to enforce.
/// </summary>
public interface ISshKeyStore
{
    Task AddAsync(SshKeyRecord record, CancellationToken ct = default);

    /// <summary>Store the role and the times of a key. What it is and whom it stands for never changes.</summary>
    Task UpdateAsync(SshKeyRecord record, CancellationToken ct = default);

    Task<SshKeyRecord?> GetAsync(string fingerprint, CancellationToken ct = default);

    /// <summary>
    /// The keys of a tenant, or of one subject in it, the oldest first. No tenant is a tenant
    /// of its own here, never a wildcard.
    /// </summary>
    Task<IReadOnlyList<SshKeyRecord>> ListAsync(string? tenantId, string? subjectId = null, CancellationToken ct = default);

    /// <summary>The keys of all tenants and of none, the oldest first.</summary>
    Task<IReadOnlyList<SshKeyRecord>> ListEveryAsync(CancellationToken ct = default);

    Task<long> CountAsync(CancellationToken ct = default);

    Task DeleteAsync(string fingerprint, CancellationToken ct = default);
}

/// <summary>Port of <c>control/plane/memory/ssh_key_store.py</c>.</summary>
internal sealed class MemorySshKeyStore : ISshKeyStore
{
    private readonly Dictionary<string, SshKeyRecord> _keys = new(StringComparer.Ordinal);

    public Task AddAsync(SshKeyRecord record, CancellationToken ct = default)
    {
        lock (_keys) _keys.Add(record.Fingerprint, record);
        return Task.CompletedTask;
    }

    public Task UpdateAsync(SshKeyRecord record, CancellationToken ct = default)
    {
        lock (_keys)
        {
            if (_keys.TryGetValue(record.Fingerprint, out var stored))
            {
                _keys[record.Fingerprint] = stored with { Role = record.Role, LastSeenAt = record.LastSeenAt, LastUsedAt = record.LastUsedAt };
            }
        }

        return Task.CompletedTask;
    }

    public Task<SshKeyRecord?> GetAsync(string fingerprint, CancellationToken ct = default)
    {
        lock (_keys) return Task.FromResult(_keys.GetValueOrDefault(fingerprint));
    }

    public Task<IReadOnlyList<SshKeyRecord>> ListAsync(string? tenantId, string? subjectId = null, CancellationToken ct = default) =>
        Task.FromResult(OldestFirst(key => key.TenantId == tenantId && (subjectId is null || key.SubjectId == subjectId)));

    public Task<IReadOnlyList<SshKeyRecord>> ListEveryAsync(CancellationToken ct = default) => Task.FromResult(OldestFirst(static _ => true));

    public Task<long> CountAsync(CancellationToken ct = default)
    {
        lock (_keys) return Task.FromResult<long>(_keys.Count);
    }

    public Task DeleteAsync(string fingerprint, CancellationToken ct = default)
    {
        lock (_keys) _keys.Remove(fingerprint);
        return Task.CompletedTask;
    }

    private IReadOnlyList<SshKeyRecord> OldestFirst(Func<SshKeyRecord, bool> which)
    {
        lock (_keys)
        {
            return [.. _keys.Values.Where(which).OrderBy(key => key.CreatedAt).ThenBy(key => key.Fingerprint, StringComparer.Ordinal)];
        }
    }
}

/// <summary>Port of <c>control/plane/sqlite/ssh_key_store.py</c>.</summary>
internal sealed class SqliteSshKeyStore(SqliteEngine engine) : ISshKeyStore
{
    private const string Select =
        "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role, "
        + "created_at, created_by, last_seen_at, last_used_at, expires_at FROM cp_ssh_keys ";

    private const string OldestFirst = " ORDER BY created_at, fingerprint";

    public async Task AddAsync(SshKeyRecord record, CancellationToken ct = default) => await ChangeAsync(
        """
        INSERT INTO cp_ssh_keys(
            fingerprint, public_key, key_type, name, subject_id, tenant_id, role,
            created_at, created_by, last_seen_at, last_used_at, expires_at)
        VALUES($fingerprint, $public, $type, $name, $subject, $tenant, $role, $created, $by, $seen, $used, $expires)
        """,
        ct,
        ("$fingerprint", record.Fingerprint), ("$public", record.PublicKey), ("$type", record.KeyType), ("$name", record.Name),
        ("$subject", record.SubjectId), ("$tenant", record.TenantId), ("$role", record.Role), ("$created", record.CreatedAt),
        ("$by", record.CreatedBy), ("$seen", record.LastSeenAt), ("$used", record.LastUsedAt), ("$expires", record.ExpiresAt))
        .ConfigureAwait(false);

    public async Task UpdateAsync(SshKeyRecord record, CancellationToken ct = default) => await ChangeAsync(
        "UPDATE cp_ssh_keys SET role = $role, last_seen_at = $seen, last_used_at = $used WHERE fingerprint = $fingerprint",
        ct,
        ("$role", record.Role), ("$seen", record.LastSeenAt), ("$used", record.LastUsedAt), ("$fingerprint", record.Fingerprint))
        .ConfigureAwait(false);

    public async Task<SshKeyRecord?> GetAsync(string fingerprint, CancellationToken ct = default) =>
        (await ReadAsync($"{Select} WHERE fingerprint = $fingerprint", ct, ("$fingerprint", fingerprint)).ConfigureAwait(false)).SingleOrDefault();

    // `IS` and not `=`: no tenant equals no tenant.
    public Task<IReadOnlyList<SshKeyRecord>> ListAsync(string? tenantId, string? subjectId = null, CancellationToken ct = default) => ReadAsync(
        $"{Select} WHERE tenant_id IS $tenant AND ($subject IS NULL OR subject_id = $subject) {OldestFirst}",
        ct,
        ("$tenant", tenantId), ("$subject", subjectId));

    public Task<IReadOnlyList<SshKeyRecord>> ListEveryAsync(CancellationToken ct = default) => ReadAsync($"{Select} {OldestFirst}", ct);

    public async Task<long> CountAsync(CancellationToken ct = default)
    {
        await using var command = Command("SELECT COUNT(*) FROM cp_ssh_keys");
        return (long)(await command.ExecuteScalarAsync(ct).ConfigureAwait(false))!;
    }

    public async Task DeleteAsync(string fingerprint, CancellationToken ct = default) =>
        await ChangeAsync("DELETE FROM cp_ssh_keys WHERE fingerprint = $fingerprint", ct, ("$fingerprint", fingerprint)).ConfigureAwait(false);

    private SqliteCommand Command(string sql, params (string Name, object? Value)[] values)
    {
        var command = engine.Command();
        command.CommandText = sql;
        foreach (var (name, value) in values) command.Parameters.AddWithValue(name, value ?? DBNull.Value);
        return command;
    }

    private async Task ChangeAsync(string sql, CancellationToken ct, params (string Name, object? Value)[] values)
    {
        await using var command = Command(sql, values);
        await command.ExecuteNonQueryAsync(ct).ConfigureAwait(false);
    }

    private async Task<IReadOnlyList<SshKeyRecord>> ReadAsync(string sql, CancellationToken ct, params (string Name, object? Value)[] values)
    {
        await using var command = Command(sql, values);
        await using var row = await command.ExecuteReaderAsync(ct).ConfigureAwait(false);
        var found = new List<SshKeyRecord>();
        while (await row.ReadAsync(ct).ConfigureAwait(false))
        {
            found.Add(new()
            {
                Fingerprint = row.GetString(0),
                PublicKey = row.GetString(1),
                KeyType = row.GetString(2),
                Name = row.GetString(3),
                SubjectId = row.GetString(4),
                TenantId = SqliteEngine.NullableString(row, 5),
                Role = row.GetString(6),
                CreatedAt = row.GetDouble(7),
                CreatedBy = row.GetString(8),
                LastSeenAt = row.GetDouble(9),
                LastUsedAt = SqliteEngine.NullableDouble(row, 10),
                ExpiresAt = SqliteEngine.NullableDouble(row, 11),
            });
        }

        return found;
    }
}
