//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.Defaults;

namespace Provide.Uterm.Transports;

/// <summary>
/// The SSH host keys that files vouch for: OpenSSH's <c>known_hosts</c>, with plain, wildcard,
/// negated, <c>[host]:port</c> and hashed names, and <c>@revoked</c> keys, which no host may
/// have. A file with a line that cannot be read is refused as a whole: that line could be a
/// revocation.
/// </summary>
internal sealed partial class KnownHosts
{
    /// <summary>The largest file that is read.</summary>
    internal const long MaxFileBytes = 4 * 1024 * 1024;

    private readonly List<Entry> _entries = [];

    private sealed record Entry(bool IsRevoked, Func<string, int, bool> Names, string Type, byte[] Key);

    /// <summary>A name that is not written out.</summary>
    [GeneratedRegex(@"^\|1\|(?<salt>[A-Za-z0-9+/]+=*)\|(?<hash>[A-Za-z0-9+/]+=*)\z", RegexOptions.CultureInvariant)]
    private static partial Regex Hashed();

    /// <summary>Without brackets a name goes with the usual port.</summary>
    [GeneratedRegex(@"^\[(?<name>[^\]]+)\](?::(?<port>[0-9]{1,5}))?\z", RegexOptions.CultureInvariant)]
    private static partial Regex WithPort();

    /// <exception cref="ArgumentException">A file is too large, or has a line that cannot be read; it is named by its number.</exception>
    internal static KnownHosts Read(IEnumerable<string> files)
    {
        var known = new KnownHosts();
        foreach (var path in files)
        {
            if (new FileInfo(path).Length > MaxFileBytes) throw new ArgumentException($"{path}: larger than {MaxFileBytes} bytes");
            var number = 0;
            foreach (var written in File.ReadLines(path))
            {
                number++;
                var line = written.Trim();
                if (line.Length == 0 || line.StartsWith('#')) continue;
                if (known.Take(line) is { } wrong) throw new ArgumentException($"{path}: line {number}: {wrong}");
            }
        }

        return known;
    }

    /// <summary>Take a line, and return what is wrong with it.</summary>
    private string? Take(string line)
    {
        var fields = line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        var marker = fields[0].StartsWith('@') ? fields[0] : null;
        if (marker is not null) fields = fields[1..];
        var key = new byte[line.Length];
        if (fields.Length < 3 || !Convert.TryFromBase64String(fields[2], key, out var length)) return "not a host key";
        key = key[..length];
        if (TypeOf(key) != fields[1]) return "not the kind of key it says";
        switch (marker)
        {
            case null or "@revoked":
                _entries.Add(new(marker is not null, NamesIn(fields[0]), fields[1], key));
                return null;
            case "@cert-authority":
                return null; // Vouches for certificates, and none is ever asked for.
            default:
                return $"unknown marker {marker}";
        }
    }

    private static Func<string, int, bool> NamesIn(string field)
    {
        if (Hashed().Match(field) is { Success: true } hashed) return HashedName(hashed.Groups["salt"].Value, hashed.Groups["hash"].Value);
        var patterns = field.Split(',').Select(one => (IsExcluded: one.StartsWith('!'), Names: Pattern(one.TrimStart('!')))).ToList();
        return (host, port) =>
        {
            var about = patterns.Where(one => one.Names(host, port)).ToList();
            return about.Count > 0 && !about.Any(one => one.IsExcluded);
        };
    }

    private static Func<string, int, bool> HashedName(string salt, string hash) => (host, port) =>
    {
        var name = port == TerminalDefaults.SshRemotePort ? host : $"[{host}]:{port}";
        var written = new byte[hash.Length];
        var key = new byte[salt.Length];
        // The form of the file, and no protection of anything.
#pragma warning disable CA5350
        return Convert.TryFromBase64String(salt, key, out var keyLength)
            && Convert.TryFromBase64String(hash, written, out var length)
            && HMACSHA1.HashData(key.AsSpan(0, keyLength), Encoding.UTF8.GetBytes(name)).AsSpan().SequenceEqual(written.AsSpan(0, length));
#pragma warning restore CA5350
    };

    private static Func<string, int, bool> Pattern(string pattern)
    {
        var written = WithPort().Match(pattern);
        var glob = (written.Success ? written.Groups["name"].Value : pattern).ToLowerInvariant();
        var at = written.Groups["port"] is { Success: true } port
            ? int.Parse(port.Value, CultureInfo.InvariantCulture)
            : TerminalDefaults.SshRemotePort;
        return (host, port) => port == at && IsDescribed(glob, host);
    }

    /// <summary>Whether <paramref name="text"/> is what <paramref name="glob"/> describes: <c>*</c> is any run of characters, <c>?</c> any one.</summary>
    private static bool IsDescribed(string glob, string text)
    {
        var (g, t, star, from) = (0, 0, -1, 0);
        while (t < text.Length)
        {
            if (g < glob.Length && glob[g] == '*')
            {
                star = g++;
                from = t;
            }
            else if (g < glob.Length && (glob[g] == '?' || glob[g] == text[t]))
            {
                g++;
                t++;
            }
            else if (star >= 0)
            {
                // The last star takes one more. Never an earlier one, so this ends.
                g = star + 1;
                t = ++from;
            }
            else
            {
                return false;
            }
        }

        return glob.AsSpan(g).Trim('*').IsEmpty;
    }

    /// <summary>The type that a key's own bytes say it is, which begin with its length.</summary>
    private static string TypeOf(byte[] key)
    {
        var length = key.Length < 4 ? 0 : BinaryPrimitives.ReadUInt32BigEndian(key);
        return length > key.Length - 4 ? "" : Encoding.Latin1.GetString(key, 4, (int)length);
    }

    private IEnumerable<Entry> About(string host, int port) =>
        _entries.Where(entry => !entry.IsRevoked && entry.Names(host.ToLowerInvariant(), port));

    /// <summary>The types of key that are known for a server, to ask it for one that can be checked.</summary>
    internal IReadOnlySet<string> TypesFor(string host, int port) => About(host, port).Select(entry => entry.Type).ToHashSet();

    /// <summary>Why the key that a server showed is not to be trusted, or null if it is.</summary>
    internal string? Complaint(string host, int port, byte[] key)
    {
        var shown = $"{TypeOf(key)} SHA256:{Convert.ToBase64String(SHA256.HashData(key)).TrimEnd('=')}";
        if (_entries.Any(entry => entry.IsRevoked && entry.Key.SequenceEqual(key))) return $"{shown} is revoked";
        var known = About(host, port).ToList();
        if (known.Count == 0) return $"no key is known for {host} port {port}";
        return known.Any(entry => entry.Key.SequenceEqual(key)) ? null : $"{shown} is not the key known for {host} port {port}";
    }
}
