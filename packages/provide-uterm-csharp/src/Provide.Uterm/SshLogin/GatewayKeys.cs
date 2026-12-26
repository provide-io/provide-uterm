//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Org.BouncyCastle.Crypto;
using Org.BouncyCastle.Crypto.EC;
using Org.BouncyCastle.Crypto.Generators;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Utilities;
using Org.BouncyCastle.OpenSsl;
using Org.BouncyCastle.Pkcs;
using Org.BouncyCastle.Security;
using Org.BouncyCastle.X509;

namespace Provide.Uterm.SshLogin;

/// <summary>
/// The two private keys of an SSH gateway: one signs passes, the other tells the SSH client
/// that it is at the right gateway. Port of <c>gateway/key_files.py</c>.
/// </summary>
/// <remarks>
/// They are made once, by <c>uterm gateway init</c>: a host key that changes with every start
/// teaches people to ignore the warning about it.
/// </remarks>
internal sealed class GatewayKeys(ECPrivateKeyParameters passKey, Ed25519PrivateKeyParameters hostKey)
{
    internal const string PassKeyFile = "gateway_key.pem";
    internal const string HostKeyFile = "ssh_host_ed25519_key";

    private const int MaxFileBytes = 64 * 1024;
    private const UnixFileMode Mine = UnixFileMode.UserRead | UnixFileMode.UserWrite;
    private const UnixFileMode Others = (UnixFileMode)0b111_111;
    private const string HostKeyLabel = "OPENSSH PRIVATE KEY";

    private static readonly ECDomainParameters P256 = new(CustomNamedCurves.GetByName("secp256r1"));

    internal ECPrivateKeyParameters PassKey { get; } = passKey;

    internal Ed25519PrivateKeyParameters HostKey { get; } = hostKey;

    /// <summary>What the server's configuration holds of the first.</summary>
    internal string PublicPem =>
        PemEncoding.WriteString(
            "PUBLIC KEY",
            SubjectPublicKeyInfoFactory.CreateSubjectPublicKeyInfo(
                new ECPublicKeyParameters("EC", P256.G.Multiply(PassKey.D), Org.BouncyCastle.Asn1.Sec.SecObjectIdentifiers.SecP256r1)).GetDerEncoded()) + "\n";

    /// <summary>What a <c>known_hosts</c> holds of the second, after the name of the host.</summary>
    internal string HostKeyLine => $"{SshSignatures.Ed25519} {Convert.ToBase64String(HostKeyBlob)}";

    internal byte[] HostKeyBlob => OpenSshPublicKeyUtilities.EncodePublicKey(HostKey.GeneratePublicKey());

    internal string HostKeyFingerprint => SshPublicKey.FingerprintOf(HostKeyBlob);

    /// <summary>Make both keys in <paramref name="directory"/>.</summary>
    /// <exception cref="FormatException">Either is there already.</exception>
    internal static GatewayKeys Create(string directory)
    {
        if (OperatingSystem.IsWindows()) Directory.CreateDirectory(directory);
        else Directory.CreateDirectory(directory, Mine | UnixFileMode.UserExecute);
        var maker = new ECKeyPairGenerator();
        maker.Init(new ECKeyGenerationParameters(P256, new SecureRandom()));
        var keys = new GatewayKeys((ECPrivateKeyParameters)maker.GenerateKeyPair().Private, new Ed25519PrivateKeyParameters(new SecureRandom()));
        var first = Path.Combine(directory, PassKeyFile);
        WriteNew(first, PemEncoding.WriteString("PRIVATE KEY", PkcsPrivateKey(keys.PassKey)));
        try
        {
            WriteNew(Path.Combine(directory, HostKeyFile), PemEncoding.WriteString(HostKeyLabel, OpenSshPrivateKeyUtilities.EncodePrivateKey(keys.HostKey)));
        }
        catch
        {
            // Half a gateway would stand in the way of the next attempt.
            File.Delete(first);
            throw;
        }

        return keys;
    }

    /// <summary>Read both keys.</summary>
    /// <exception cref="FormatException">One is no such key, or others can read it.</exception>
    internal static GatewayKeys Load(string directory)
    {
        var (passFile, hostFile) = (Path.Combine(directory, PassKeyFile), Path.Combine(directory, HostKeyFile));
        var (passPem, hostPem) = (ReadPrivate(passFile), ReadPrivate(hostFile));
        var passKey = Read(() => PassKeyIn(passPem)) ?? throw new FormatException($"{passFile} holds no private key without a passphrase");
        if (passKey is not ECPrivateKeyParameters { Parameters: var curve } signer || !IsP256(curve))
        {
            throw new FormatException($"{passFile} must hold a P-256 key");
        }

        var hostKey = Read(() => HostKeyIn(hostPem)) ?? throw new FormatException($"{hostFile} holds no OpenSSH private key without a passphrase");
        return hostKey is Ed25519PrivateKeyParameters host
            ? new(signer, host)
            : throw new FormatException($"{hostFile} must hold an Ed25519 key");
    }

    private static bool IsP256(ECDomainParameters curve) =>
        curve.N.Equals(P256.N)
        && curve.G.AffineXCoord.ToBigInteger().Equals(P256.G.AffineXCoord.ToBigInteger())
        && curve.G.AffineYCoord.ToBigInteger().Equals(P256.G.AffineYCoord.ToBigInteger());

    private static byte[] PkcsPrivateKey(ECPrivateKeyParameters key) =>
        PrivateKeyInfoFactory.CreatePrivateKeyInfo(
            new ECPrivateKeyParameters("EC", key.D, Org.BouncyCastle.Asn1.Sec.SecObjectIdentifiers.SecP256r1)).GetDerEncoded();

    /// <summary>What <paramref name="read"/> finds, or null if it is no key that can be read.</summary>
    private static AsymmetricKeyParameter? Read(Func<AsymmetricKeyParameter?> read)
    {
        try
        {
            return read();
        }
        catch (Exception)
        {
            // Every reader of keys has errors of its own.
            return null;
        }
    }

    private static AsymmetricKeyParameter? PassKeyIn(byte[] pem)
    {
        using var text = new StringReader(Encoding.ASCII.GetString(pem));
        using var reader = new PemReader(text);
        return reader.ReadObject() switch
        {
            AsymmetricCipherKeyPair pair => pair.Private,
            AsymmetricKeyParameter { IsPrivate: true } key => key,
            _ => null,
        };
    }

    private static AsymmetricKeyParameter? HostKeyIn(byte[] pem)
    {
        var text = Encoding.ASCII.GetString(pem);
        var fields = PemEncoding.Find(text);
        return text[fields.Label] == HostKeyLabel
            ? OpenSshPrivateKeyUtilities.ParsePrivateKeyBlob(Convert.FromBase64String(text[fields.Base64Data]))
            : null;
    }

    private static void WriteNew(string path, string pem)
    {
        // Exclusively: neither a file nor a link that is already there is written to.
        var how = new FileStreamOptions { Mode = FileMode.CreateNew, Access = FileAccess.Write };
        if (!OperatingSystem.IsWindows()) how.UnixCreateMode = Mine;
        FileStream file;
        try
        {
            file = new FileStream(path, how);
        }
        catch (IOException) when (File.Exists(path) || new FileInfo(path).LinkTarget is not null)
        {
            throw new FormatException($"{path} is there already, and stays as it is");
        }

        using (file) file.Write(Encoding.ASCII.GetBytes(pem + "\n"));
    }

    private static byte[] ReadPrivate(string path)
    {
        if (Directory.Exists(path)) throw new FormatException($"{path} is not a file");
        using var file = new FileStream(path, FileMode.Open, FileAccess.Read);
        // Asked of the open file, so that it is the one that is read.
        if (!file.CanSeek) throw new FormatException($"{path} is not a file");
        if (!OperatingSystem.IsWindows() && (File.GetUnixFileMode(file.SafeFileHandle) & Others) != 0)
        {
            throw new FormatException($"{path} can be read by others: chmod 600 {path}");
        }

        if (file.Length > MaxFileBytes) throw new FormatException($"{path} is too large for a key");
        var held = new byte[file.Length];
        return held[..file.ReadAtLeast(held, held.Length, throwOnEndOfStream: false)];
    }
}
