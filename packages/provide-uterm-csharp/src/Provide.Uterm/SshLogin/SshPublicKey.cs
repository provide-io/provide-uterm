//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Collections.Frozen;
using System.Numerics;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;

namespace Provide.Uterm.SshLogin;

/// <summary>Text that is no key to log in with. The message is for the person who sent it.</summary>
/// <param name="reason">Why, in a word.</param>
internal sealed class SshKeyTextException(string reason) : FormatException(Messages[reason])
{
    private const string Taken = "ssh-ed25519, ecdsa-sha2-nistp256/384/521, their sk- forms, and ssh-rsa from 3072 bits";

    private static readonly FrozenDictionary<string, string> Messages = new Dictionary<string, string>
    {
        ["size"] = "the public key is longer than 16 KiB",
        ["private"] = "this is a private key, which nobody but its owner may see: make a new key pair, and add the file that ends in .pub",
        ["lines"] = "a public key is one line",
        ["characters"] = "the public key holds control characters",
        ["empty"] = "the public key is empty",
        ["dsa"] = "DSA keys are not taken",
        ["certificate"] = "certificates are not taken: add the key itself",
        ["options"] = "the line starts with options: add the key without them",
        ["type"] = $"this is no public key of a type that is taken: {Taken}",
        ["damaged"] = "the public key is damaged: copy the whole line of the file that ends in .pub",
        ["rsa_size"] = "an RSA key needs 3072 to 16384 bits",
    }.ToFrozenDictionary();

    public string Reason { get; } = reason;
}

/// <summary>
/// A public SSH key without its comment, read from the line of <c>id_ed25519.pub</c>. Port of
/// <c>server/ssh_key_text.py</c>; the corpus <c>sshkeys</c> holds every port to it.
/// </summary>
/// <remarks>
/// Whether the point of an elliptic key is on its curve is not asked: with a point that is not,
/// nobody can log in.
/// </remarks>
internal sealed partial record SshPublicKey(string Type, string Text, string Fingerprint)
{
    /// <summary>The longest line that is read, in bytes of UTF-8.</summary>
    internal const int MaxLineBytes = 16 * 1024;
    internal const int MinRsaBits = 3072;
    internal const int MaxRsaBits = 16384;

    private const string Rsa = "ssh-rsa";
    private const string Dsa = "ssh-dss";
    private const int Ed25519Bytes = 32;
    private const int MaxExponentBits = 24;
    private const int LengthBytes = 4;

    // Of each type that is taken: the curve and the length of its uncompressed point, and
    // whether the key is in a device of its own, whose application follows.
    private static readonly FrozenDictionary<string, (string? Curve, int Length, bool InDevice)> Elliptic =
        new Dictionary<string, (string?, int, bool)>
        {
            ["ssh-ed25519"] = (null, Ed25519Bytes, false),
            ["sk-ssh-ed25519@openssh.com"] = (null, Ed25519Bytes, true),
            ["ecdsa-sha2-nistp256"] = ("nistp256", 65, false),
            ["ecdsa-sha2-nistp384"] = ("nistp384", 97, false),
            ["ecdsa-sha2-nistp521"] = ("nistp521", 133, false),
            ["sk-ecdsa-sha2-nistp256@openssh.com"] = ("nistp256", 65, true),
        }.ToFrozenDictionary();

    /// <summary>The key in <paramref name="line"/>.</summary>
    /// <exception cref="SshKeyTextException">It is none that is taken.</exception>
    internal static SshPublicKey Parse(string line)
    {
        if (Encoding.UTF8.GetByteCount(line) > MaxLineBytes) throw new SshKeyTextException("size");
        if (line.Contains("PRIVATE KEY-", StringComparison.Ordinal)) throw new SshKeyTextException("private");
        line = line.Trim(' ', '\t', '\r', '\n');
        if (line.AsSpan().ContainsAny('\n', '\r')) throw new SshKeyTextException("lines");
        if (Controls().IsMatch(line)) throw new SshKeyTextException("characters");
        var fields = line.Split([' ', '\t'], StringSplitOptions.RemoveEmptyEntries);
        if (fields.Length == 0) throw new SshKeyTextException("empty");
        if (!IsTaken(fields[0])) throw new SshKeyTextException(WhyNot(fields));
        if (fields.Length == 1) throw new SshKeyTextException("damaged");
        var blob = Blob(fields[1]);
        Check(fields[0], blob);
        return new(fields[0], $"{fields[0]} {fields[1]}", FingerprintOf(blob));
    }

    /// <summary>The key that <paramref name="blob"/> is, which is how it travels.</summary>
    /// <exception cref="SshKeyTextException">It is none that is taken.</exception>
    internal static SshPublicKey FromBlob(ReadOnlySpan<byte> blob)
    {
        var type = Strings(blob).FirstOrDefault() ?? throw new SshKeyTextException("damaged");
        return Parse($"{Encoding.ASCII.GetString(type)} {Convert.ToBase64String(blob)}");
    }

    /// <summary>The SHA-256 fingerprint of a key, as OpenSSH writes it: 32 bytes end in one "=", which it leaves out.</summary>
    internal static string FingerprintOf(ReadOnlySpan<byte> blob) => $"SHA256:{Convert.ToBase64String(SHA256.HashData(blob))[..^1]}";

    private static bool IsTaken(string type) => type == Rsa || Elliptic.ContainsKey(type);

    /// <summary>Why a line is refused whose first field is no type that is taken.</summary>
    private static string WhyNot(string[] fields)
    {
        if (fields[0] == Dsa) return "dsa";
        if (Certificate().IsMatch(fields[0])) return "certificate";
        return fields.Skip(1).Any(field => IsTaken(field) || field == Dsa || Certificate().IsMatch(field)) ? "options" : "type";
    }

    private static byte[] Blob(string text)
    {
        // Another spelling of the same bytes would be the same key under another text.
        var blob = new byte[text.Length];
        return Convert.TryFromBase64String(text, blob, out var length) && Convert.ToBase64String(blob, 0, length) == text
            ? blob[..length]
            : throw new SshKeyTextException("damaged");
    }

    private static void Check(string type, byte[] blob)
    {
        var parts = Strings(blob);
        if (parts.Count == 0 || !Is(parts[0], type)) throw new SshKeyTextException("damaged");
        parts.RemoveAt(0);
        if (type == Rsa)
        {
            CheckRsa(parts);
            return;
        }

        var (curve, length, inDevice) = Elliptic[type];
        if (curve is not null)
        {
            if (parts.Count == 0 || !Is(parts[0], curve)) throw new SshKeyTextException("damaged");
            parts.RemoveAt(0);
        }

        if (parts.Count != (inDevice ? 2 : 1) || parts[0].Length != length || (curve is not null && parts[0][0] != 4))
        {
            throw new SshKeyTextException("damaged");
        }

        static bool Is(byte[] part, string word) => part.AsSpan().SequenceEqual(Encoding.ASCII.GetBytes(word));
    }

    /// <summary>The strings that <paramref name="blob"/> is made of; each has its length before it.</summary>
    internal static List<byte[]> Strings(ReadOnlySpan<byte> blob)
    {
        var parts = new List<byte[]>();
        while (!blob.IsEmpty)
        {
            if (blob.Length < LengthBytes) throw new SshKeyTextException("damaged");
            var length = BinaryPrimitives.ReadUInt32BigEndian(blob);
            blob = blob[LengthBytes..];
            if (length > blob.Length) throw new SshKeyTextException("damaged");
            parts.Add(blob[..(int)length].ToArray());
            blob = blob[(int)length..];
        }

        return parts;
    }

    private static void CheckRsa(List<byte[]> parts)
    {
        if (parts.Count != 2) throw new SshKeyTextException("damaged");
        var numbers = parts.ConvertAll(part =>
        {
            var number = new BigInteger(part, isUnsigned: true, isBigEndian: true);
            // The one spelling of a positive number: a zero before a first bit that is set, and no other.
            return !number.IsEven && part.Length == (number.GetBitLength() / 8) + 1 ? number : throw new SshKeyTextException("damaged");
        });
        if (numbers[0] < 3 || numbers[0].GetBitLength() > MaxExponentBits) throw new SshKeyTextException("damaged");
        if (numbers[1].GetBitLength() is < MinRsaBits or > MaxRsaBits) throw new SshKeyTextException("rsa_size");
    }

    [GeneratedRegex(@"\A.+-cert-v[0-9]+@openssh\.com\z")]
    private static partial Regex Certificate();

    [GeneratedRegex(@"[\x00-\x08\x0a-\x1f\x7f]")]
    private static partial Regex Controls();
}

/// <summary>The names that people give to things.</summary>
internal static partial class PlainText
{
    /// <summary>The longest name of a key, in code points.</summary>
    internal const int MaxKeyNameChars = 64;

    /// <summary><paramref name="text"/> without the spaces around it, or null if it cannot name a key.</summary>
    internal static string? NameOfKey(string text) => text.Trim(' ') is var name && Is(name, MaxKeyNameChars) ? name : null;

    /// <summary>
    /// Whether <paramref name="text"/> can name something: not empty, not longer than so many
    /// code points, no controls, no half characters, no space around it.
    /// </summary>
    internal static bool Is(string text, int maxChars)
    {
        if (text.Length == 0 || text != text.Trim(' ') || Unseen().IsMatch(text)) return false;
        var count = 0;
        for (var rest = text.AsSpan(); !rest.IsEmpty; count++)
        {
            if (Rune.DecodeFromUtf16(rest, out _, out var units) != System.Buffers.OperationStatus.Done) return false;
            rest = rest[units..];
        }

        return count <= maxChars;
    }

    /// <summary><paramref name="text"/> without what a terminal would act on or a reader would not see.</summary>
    internal static string WithoutControls(string text) => Unseen().Replace(text, "");

    // What can hide or turn around the text beside it: the controls of ASCII and Latin-1, the
    // breaks of lines and paragraphs, and the marks of direction.
    [GeneratedRegex(@"[\x00-\x1f\x7f-\x9f\u200e\u200f\u2028-\u202e\u2066-\u2069]")]
    private static partial Regex Unseen();
}
