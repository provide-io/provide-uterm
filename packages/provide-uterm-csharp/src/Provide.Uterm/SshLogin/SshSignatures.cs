//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;
using Microsoft.DevTunnels.Ssh.Algorithms;
using Org.BouncyCastle.Crypto.Parameters;
using ECCurve = System.Security.Cryptography.ECCurve;
using ECDsa = System.Security.Cryptography.ECDsa;
using ECPoint = System.Security.Cryptography.ECPoint;
using SshBuffer = Microsoft.DevTunnels.Ssh.Buffer;

namespace Provide.Uterm.SshLogin;

/// <summary>
/// The signatures a gateway takes and makes. The library has no Ed25519 and no key in a device
/// of its own, and it keeps a key in the form it has read: a fingerprint is of the key as it
/// came, so what verifies has to read the same bytes.
/// </summary>
internal static class SshSignatures
{
    internal const string Ed25519 = "ssh-ed25519";

    private const string DeviceEd25519 = "sk-ssh-ed25519@openssh.com";
    private const string DeviceP256 = "sk-ecdsa-sha2-nistp256@openssh.com";
    private const string Rsa = "ssh-rsa";

    /// <summary>One byte of what the person did, and a counter of four, behind the signature of a device.</summary>
    private const int DeviceTailBytes = 5;

    /// <summary>Set in the first of them when somebody touched the device.</summary>
    private const byte Touched = 0x01;

    /// <summary>
    /// Those a person may prove a key with, the best first, and the type of the key. Never
    /// "ssh-rsa" itself, which is RSA with SHA-1.
    /// </summary>
    internal static readonly (string Name, string KeyType)[] Taken =
    [
        (Ed25519, Ed25519),
        (DeviceEd25519, DeviceEd25519),
        ("ecdsa-sha2-nistp256", "ecdsa-sha2-nistp256"),
        ("ecdsa-sha2-nistp384", "ecdsa-sha2-nistp384"),
        ("ecdsa-sha2-nistp521", "ecdsa-sha2-nistp521"),
        (DeviceP256, DeviceP256),
        ("rsa-sha2-512", Rsa),
        ("rsa-sha2-256", Rsa),
    ];

    /// <summary>
    /// Whether the key in <paramref name="blob"/> made <paramref name="signature"/> over
    /// <paramref name="data"/>, and, if it is in a device, somebody touched that for it.
    /// </summary>
    /// <param name="algorithm">One of the names in <see cref="Taken"/>.</param>
    /// <param name="tail">What stands behind the signature, for a key in a device.</param>
    internal static bool IsSigned(string algorithm, byte[] blob, byte[] data, byte[] signature, ReadOnlySpan<byte> tail)
    {
        try
        {
            // First of all, for a key without limits could keep this machine busy.
            _ = SshPublicKey.FromBlob(blob);
            var key = SshPublicKey.Strings(blob);
            if (algorithm is DeviceEd25519 or DeviceP256)
            {
                if (tail.Length < DeviceTailBytes || (tail[0] & Touched) == 0) return false;
                data = [.. SHA256.HashData(key[^1]), .. tail[..DeviceTailBytes], .. SHA256.HashData(data)];
            }

            return algorithm switch
            {
                Ed25519 or DeviceEd25519 => new Ed25519PublicKeyParameters(key[1]).Verify(
                    Org.BouncyCastle.Math.EC.Rfc8032.Ed25519.Algorithm.Ed25519, null, data, 0, data.Length, Exactly(signature, Ed25519PrivateKeyParameters.SignatureSize), 0),
                "ecdsa-sha2-nistp384" => IsSigned(ECCurve.NamedCurves.nistP384, HashAlgorithmName.SHA384, key[2], data, signature),
                "ecdsa-sha2-nistp521" => IsSigned(ECCurve.NamedCurves.nistP521, HashAlgorithmName.SHA512, key[2], data, signature),
                "rsa-sha2-512" => IsSignedByRsa(HashAlgorithmName.SHA512, key, data, signature),
                "rsa-sha2-256" => IsSignedByRsa(HashAlgorithmName.SHA256, key, data, signature),
                _ => IsSigned(ECCurve.NamedCurves.nistP256, HashAlgorithmName.SHA256, key[2], data, signature),
            };
        }
        catch (Exception unread) when (unread is CryptographicException or ArgumentException or FormatException)
        {
            // Cut short, too long, or a point that is on no curve: it proves nothing.
            return false;
        }
    }

    private static byte[] Exactly(byte[] signature, int length) =>
        signature.Length == length ? signature : throw new FormatException("no such signature");

    private static bool IsSigned(ECCurve curve, HashAlgorithmName hash, byte[] point, byte[] data, byte[] signature)
    {
        var half = point.Length / 2;
        // The point begins with a byte that says that both numbers follow.
        using var key = SshPeerKey.Import<ECDsa>(
            new ECParameters { Curve = curve, Q = new ECPoint { X = point[1..(half + 1)], Y = point[(half + 1)..] } }, ECDsa.Create);
        byte[] numbers = [.. SshPublicKey.Strings(signature).SelectMany(number => Padded(number, half))];
        return key.VerifyData(data, Exactly(numbers, 2 * half), hash, DSASignatureFormat.IeeeP1363FixedFieldConcatenation);
    }

    private static bool IsSignedByRsa(HashAlgorithmName hash, List<byte[]> key, byte[] data, byte[] signature)
    {
        // A zero in front says that a number is not negative.
        var modulus = key[2].AsSpan().TrimStart((byte)0).ToArray();
        using var rsa = RSA.Create(new RSAParameters { Exponent = key[1], Modulus = modulus });
        return rsa.VerifyData(data, Padded(signature, modulus.Length), hash, RSASignaturePadding.Pkcs1);
    }

    /// <summary>A number in as many bytes; one that needs more is an error.</summary>
    private static byte[] Padded(byte[] number, int length)
    {
        var digits = number.AsSpan().TrimStart((byte)0);
        return digits.Length <= length ? [.. new byte[length - digits.Length], .. digits] : throw new FormatException("the number is too long");
    }

    /// <summary>A key that a client offers, in the bytes in which it came.</summary>
    internal sealed class OfferedKey(string keyType) : IKeyPair
    {
        internal byte[] Blob { get; private set; } = [];

        public string KeyAlgorithmName => keyType;

        public bool HasPrivateKey => false;

        public string? Comment { get; set; }

        public void SetPublicKeyBytes(SshBuffer keyBytes)
        {
            Blob = keyBytes.ToArray();
            // Such as an RSA key that is to be verified as an Ed25519 one.
            if (Blob.Length < sizeof(int) + keyType.Length
                || BinaryPrimitives.ReadInt32BigEndian(Blob) != keyType.Length
                || !Blob.AsSpan(sizeof(int), keyType.Length).SequenceEqual(Encoding.ASCII.GetBytes(keyType)))
            {
                throw new FormatException("the key is of another type than its algorithm");
            }
        }

        public SshBuffer GetPublicKeyBytes(string? algorithmName = null) => SshBuffer.From(Blob);

        public void Dispose()
        {
        }
    }

    /// <summary>The host key of a gateway, which signs.</summary>
    internal sealed class HostKey(GatewayKeys keys) : IKeyPair
    {
        internal Ed25519PrivateKeyParameters Signer => keys.HostKey;

        public string KeyAlgorithmName => Ed25519;

        public bool HasPrivateKey => true;

        public string? Comment { get; set; }

        public void SetPublicKeyBytes(SshBuffer keyBytes) => throw new NotSupportedException();

        public SshBuffer GetPublicKeyBytes(string? algorithmName = null) => SshBuffer.From(keys.HostKeyBlob);

        public void Dispose()
        {
        }
    }

    /// <summary>One of <see cref="Taken"/>, as the library asks for it.</summary>
    internal sealed class Algorithm(string name, string keyType) : PublicKeyAlgorithm(name, keyType, hashAlgorithmName: "")
    {
        public override IKeyPair CreateKeyPair() => new OfferedKey(KeyAlgorithmName);

        public override IKeyPair GenerateKeyPair(int? keySizeInBits = null) => throw new NotSupportedException();

        public override ISigner CreateSigner(IKeyPair keyPair) => new Signer(((HostKey)keyPair).Signer);

        public override IVerifier CreateVerifier(IKeyPair keyPair) => new Verifier(Name, ((OfferedKey)keyPair).Blob);
    }

    private sealed class Signer(Ed25519PrivateKeyParameters key) : ISigner
    {
        public int DigestLength => Ed25519PrivateKeyParameters.SignatureSize;

        public void Sign(SshBuffer data, SshBuffer signature) =>
            key.Sign(Org.BouncyCastle.Math.EC.Rfc8032.Ed25519.Algorithm.Ed25519, null, data.Array, data.Offset, data.Count, signature.Array, signature.Offset);

        public void Dispose()
        {
        }
    }

    private sealed class Verifier(string algorithm, byte[] blob) : IVerifier
    {
        public int DigestLength => 0;

        // The signature is a part of the message, in which its tail follows.
        public bool Verify(SshBuffer data, SshBuffer signature) =>
            IsSigned(algorithm, blob, data.ToArray(), signature.ToArray(), signature.Array.AsSpan(signature.Offset + signature.Count));

        public void Dispose()
        {
        }
    }
}
