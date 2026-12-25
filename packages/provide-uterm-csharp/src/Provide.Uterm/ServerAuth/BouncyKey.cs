//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using Microsoft.IdentityModel.Tokens;
using Org.BouncyCastle.Asn1.Sec;
using Org.BouncyCastle.Crypto;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Signers;
using Org.BouncyCastle.Math;
using Org.BouncyCastle.Security;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// A public key .NET itself cannot verify with on every system: Ed25519, Ed448
/// (<c>EdDSA</c>) and secp256k1 (<c>ES256K</c>). BouncyCastle does.
/// </summary>
internal sealed class BouncyKey : AsymmetricSecurityKey, ICryptoProvider
{
    internal const string EdDsa = "EdDSA";
    internal const string Es256K = "ES256K";

    /// <summary>One of the 32-byte numbers an ES256K signature consists of.</summary>
    private const int HalfSignature = 32;

    private readonly AsymmetricKeyParameter _key;
    private readonly string _algorithm;

    private BouncyKey(AsymmetricKeyParameter key, string algorithm)
    {
        _key = key;
        _algorithm = algorithm;
        CryptoProviderFactory = new CryptoProviderFactory { CustomCryptoProvider = this, CacheSignatureProviders = false };
    }

    /// <summary>The key of a SubjectPublicKeyInfo, or null if .NET has a type for it.</summary>
    internal static BouncyKey? FromDer(byte[] der) => PublicKeyFactory.CreateKey(der) switch
    {
        (Ed25519PublicKeyParameters or Ed448PublicKeyParameters) and var key => new BouncyKey(key, EdDsa),
        ECPublicKeyParameters { PublicKeyParamSet: { } curve } key when curve.Equals(SecObjectIdentifiers.SecP256k1) => new BouncyKey(key, Es256K),
        _ => null,
    };

    internal static BouncyKey Ed25519(byte[] x) => new(new Ed25519PublicKeyParameters(x), EdDsa);

    internal static BouncyKey Ed448(byte[] x) => new(new Ed448PublicKeyParameters(x), EdDsa);

    internal static BouncyKey Secp256K1(byte[] x, byte[] y)
    {
        var curve = ECDomainParameters.LookupName("secp256k1");
        return new(new ECPublicKeyParameters(curve.Curve.CreatePoint(new BigInteger(1, x), new BigInteger(1, y)), curve), Es256K);
    }

    public override int KeySize => _key is Ed448PublicKeyParameters ? 448 : 256;

    [Obsolete("The base class asks for it.")]
    public override bool HasPrivateKey => false;

    public override PrivateKeyStatus PrivateKeyStatus => PrivateKeyStatus.DoesNotExist;

    bool ICryptoProvider.IsSupportedAlgorithm(string algorithm, params object[] args) => algorithm == _algorithm;

    object ICryptoProvider.Create(string algorithm, params object[] args) => new Verifier(this, algorithm);

    void ICryptoProvider.Release(object cryptoInstance)
    {
        // It holds nothing.
    }

    private bool Verifies(byte[] input, byte[] signature)
    {
        if (_key is ECPublicKeyParameters)
        {
            var signer = new ECDsaSigner();
            signer.Init(forSigning: false, _key);
            return signature.Length == 2 * HalfSignature && signer.VerifySignature(
                SHA256.HashData(input),
                new BigInteger(1, signature, 0, HalfSignature),
                new BigInteger(1, signature, HalfSignature, HalfSignature));
        }

        ISigner edwards = _key is Ed448PublicKeyParameters ? new Ed448Signer([]) : new Ed25519Signer();
        edwards.Init(forSigning: false, _key);
        edwards.BlockUpdate(input, 0, input.Length);
        return edwards.VerifySignature(signature);
    }

    private sealed class Verifier(BouncyKey key, string algorithm) : SignatureProvider(key, algorithm)
    {
        public override bool Verify(byte[] input, byte[] signature) => key.Verifies(input, signature);

        public override bool Verify(
            byte[] input, int inputOffset, int inputLength, byte[] signature, int signatureOffset, int signatureLength) =>
            Verify(input.AsSpan(inputOffset, inputLength).ToArray(), signature.AsSpan(signatureOffset, signatureLength).ToArray());

        public override byte[] Sign(byte[] input) => throw new NotSupportedException("a public key signs nothing");

        protected override void Dispose(bool disposing)
        {
            // It holds nothing.
        }
    }
}
