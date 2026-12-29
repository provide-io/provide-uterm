//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Numerics;
using System.Security.Cryptography;
using Microsoft.DevTunnels.Ssh.Algorithms;
using ECCurve = System.Security.Cryptography.ECCurve;
using ECDiffieHellman = System.Security.Cryptography.ECDiffieHellman;
using ECPoint = System.Security.Cryptography.ECPoint;
using HashName = System.Security.Cryptography.HashAlgorithmName;
using SshBuffer = Microsoft.DevTunnels.Ssh.Buffer;

namespace Provide.Uterm.SshLogin;

/// <summary>
/// The exchange of keys over an elliptic curve (RFC 5656). That of the library needs OpenSSL
/// where the system is not Windows, and a Mac has none.
/// </summary>
internal sealed class SshKeyExchange : KeyExchangeAlgorithm
{
    internal static readonly SshKeyExchange P384 = new("ecdh-sha2-nistp384", 384, ECCurve.NamedCurves.nistP384, HashName.SHA384, SHA384.HashSizeInBytes);
    internal static readonly SshKeyExchange P256 = new("ecdh-sha2-nistp256", 256, ECCurve.NamedCurves.nistP256, HashName.SHA256, SHA256.HashSizeInBytes);

    private readonly ECCurve _curve;
    private readonly HashName _hash;

    private SshKeyExchange(string name, int bits, ECCurve curve, HashName hash, int hashBytes)
        : base(name, bits, hash.Name!, hashBytes) => (_curve, _hash) = (curve, hash);

    public override IKeyExchange CreateKeyExchange() => new Exchange(_curve, _hash, HashDigestLength);

    private sealed class Exchange(ECCurve curve, HashName hash, int hashBytes) : IKeyExchange
    {
        /// <summary>Says that both numbers of a point follow.</summary>
        private const byte Uncompressed = 4;

        private readonly ECDiffieHellman _own = ECDiffieHellman.Create(curve);

        public int DigestLength => hashBytes;

        public SshBuffer StartKeyExchange()
        {
            var point = _own.ExportParameters(includePrivateParameters: false).Q;
            return SshBuffer.From([Uncompressed, .. point.X!, .. point.Y!]);
        }

        /// <summary>The number both ends have then, as the protocol writes one: no zeros in front but for one that says that it is not negative.</summary>
        public SshBuffer DecryptKeyExchange(SshBuffer exchangeValue)
        {
            var said = exchangeValue.ToArray();
            var half = (_own.KeySize + 7) / 8;
            if (said.Length != 1 + (2 * half) || said[0] != Uncompressed) throw new CryptographicException("the client's value is no point");
            // One that is not on the curve is refused here.
            using var other = SshPeerKey.Import<ECDiffieHellman>(
                new ECParameters { Curve = curve, Q = new ECPoint { X = said[1..(1 + half)], Y = said[(1 + half)..] } }, ECDiffieHellman.Create);
            var secret = _own.DeriveRawSecretAgreement(other.PublicKey);
            return SshBuffer.From(new BigInteger(secret, isUnsigned: true, isBigEndian: true).ToByteArray(isBigEndian: true));
        }

        /// <summary>The library asks for a signature and means the hash of the exchange.</summary>
        public void Sign(SshBuffer data, SshBuffer signature) =>
            CryptographicOperations.HashData(hash, data.Array.AsSpan(data.Offset, data.Count), signature.Array.AsSpan(signature.Offset, signature.Count));

        public void Dispose() => _own.Dispose();
    }
}
