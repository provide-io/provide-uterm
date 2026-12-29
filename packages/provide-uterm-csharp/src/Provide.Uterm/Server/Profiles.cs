//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.Json.Serialization;

namespace Provide.Uterm.Server;

/// <summary>Connection profile (Go serverconfig.ConnectionProfile / profiles.py).</summary>
public sealed class ConnectionProfile
{
    [JsonRequired]
    public string ProfileId { get; set; } = "";
    [JsonRequired]
    public string Owner { get; set; } = "";
    /// <summary>The tenant of its owner, if any.</summary>
    [JsonIgnore(Condition = JsonIgnoreCondition.Never)]
    public string? TenantId { get; set; }
    [JsonRequired]
    public string Name { get; set; } = "Unnamed";
    [JsonRequired]
    public string ConnectorType { get; set; } = "ssh";
    public string? Host { get; set; }
    public int? Port { get; set; }
    public string? Username { get; set; }
    public List<string> Tags { get; set; } = new();
    public string InputMode { get; set; } = "open";
    public bool RecordingEnabled { get; set; }
    public string Visibility { get; set; } = "private";
    [JsonRequired]
    public double CreatedAt { get; set; }
    [JsonRequired]
    public double UpdatedAt { get; set; }

    internal bool IsListedFor(string? owner) => owner is null || Owner == owner || Visibility == "shared";
}

public interface IProfileStore
{
    /// <summary>Everybody's, or those of <paramref name="ownerFilter"/> and the shared ones.</summary>
    IReadOnlyList<ConnectionProfile> ListProfiles(string? ownerFilter);
    ConnectionProfile? GetProfile(string profileId);
    ConnectionProfile CreateProfile(ConnectionProfile profile);
    ConnectionProfile? UpdateProfile(string profileId, Action<ConnectionProfile> apply);
    bool DeleteProfile(string profileId);
}

/// <summary>
/// The profiles of <c>profiles.directory</c>, in the one file Python's
/// <c>FileProfileStore</c> keeps them in, so either server reads what the other wrote.
/// It is read each time, and replaced whole.
/// </summary>
public sealed class FileProfileStore : IProfileStore
{
    private static readonly JsonSerializerOptions Written = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        UnmappedMemberHandling = JsonUnmappedMemberHandling.Disallow,
        WriteIndented = true,
    };

    private readonly object _gate = new();
    private readonly string _directory;
    private readonly string _path;

    public FileProfileStore(string directory)
    {
        _directory = directory;
        _path = Path.Combine(directory, "profiles.json");
        // Profiles hold logins.
        FileIo.FileIo.KeepToOwner(_path);
    }

    public IReadOnlyList<ConnectionProfile> ListProfiles(string? ownerFilter)
    {
        lock (_gate) return Read().Where(p => p.IsListedFor(ownerFilter)).ToList();
    }

    public ConnectionProfile? GetProfile(string profileId)
    {
        lock (_gate) return Read().Find(p => p.ProfileId == profileId);
    }

    public ConnectionProfile CreateProfile(ConnectionProfile profile)
    {
        lock (_gate) Write([.. Read(), profile]);
        return profile;
    }

    public ConnectionProfile? UpdateProfile(string profileId, Action<ConnectionProfile> apply)
    {
        lock (_gate)
        {
            var profiles = Read();
            if (profiles.Find(p => p.ProfileId == profileId) is not { } profile) return null;
            apply(profile);
            profile.UpdatedAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
            Write(profiles);
            return profile;
        }
    }

    public bool DeleteProfile(string profileId)
    {
        lock (_gate)
        {
            var profiles = Read();
            if (profiles.RemoveAll(p => p.ProfileId == profileId) == 0) return false;
            Write(profiles);
            return true;
        }
    }

    private List<ConnectionProfile> Read()
    {
        if (!File.Exists(_path)) return [];
        try
        {
            return JsonSerializer.Deserialize<List<ConnectionProfile>>(File.ReadAllText(_path), Written) ?? [];
        }
        catch (JsonException exc)
        {
            // Better no profiles than their loss: writing would replace the file.
            throw new InvalidDataException($"Profiles store is corrupt at {_path}: {exc.Message}", exc);
        }
    }

    private void Write(List<ConnectionProfile> profiles)
    {
        Directory.CreateDirectory(_directory);
        var written = _path + ".tmp";
        FileIo.FileIo.WritePrivate(written, JsonSerializer.SerializeToUtf8Bytes(profiles, Written));
        File.Move(written, _path, overwrite: true);
    }
}

public sealed class InMemoryProfileStore : IProfileStore
{
    private readonly object _gate = new();
    private readonly Dictionary<string, ConnectionProfile> _profiles = new(StringComparer.Ordinal);

    public IReadOnlyList<ConnectionProfile> ListProfiles(string? ownerFilter)
    {
        lock (_gate)
        {
            return _profiles.Values.Where(p => p.IsListedFor(ownerFilter)).Select(Clone).ToList();
        }
    }

    public ConnectionProfile? GetProfile(string profileId)
    {
        lock (_gate)
        {
            return _profiles.TryGetValue(profileId, out var p) ? Clone(p) : null;
        }
    }

    public ConnectionProfile CreateProfile(ConnectionProfile profile)
    {
        lock (_gate)
        {
            _profiles[profile.ProfileId] = Clone(profile);
            return Clone(profile);
        }
    }

    public ConnectionProfile? UpdateProfile(string profileId, Action<ConnectionProfile> apply)
    {
        lock (_gate)
        {
            if (!_profiles.TryGetValue(profileId, out var p)) return null;
            apply(p);
            p.UpdatedAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
            return Clone(p);
        }
    }

    public bool DeleteProfile(string profileId)
    {
        lock (_gate) return _profiles.Remove(profileId);
    }

    private static ConnectionProfile Clone(ConnectionProfile p) => new()
    {
        ProfileId = p.ProfileId,
        Owner = p.Owner,
        TenantId = p.TenantId,
        Name = p.Name,
        ConnectorType = p.ConnectorType,
        Host = p.Host,
        Port = p.Port,
        Username = p.Username,
        Tags = p.Tags.ToList(),
        InputMode = p.InputMode,
        RecordingEnabled = p.RecordingEnabled,
        Visibility = p.Visibility,
        CreatedAt = p.CreatedAt,
        UpdatedAt = p.UpdatedAt,
    };
}
