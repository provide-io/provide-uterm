//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Security.Cryptography;
using Microsoft.DevTunnels.Ssh.Algorithms;
using AesGcm = System.Security.Cryptography.AesGcm;
using SshBuffer = Microsoft.DevTunnels.Ssh.Buffer;

namespace Provide.Uterm.SshLogin;

/// <summary>
/// AES-256 in Galois/Counter Mode as OpenSSH speaks it, the only cipher of the gateway. That of
/// the library needs OpenSSL where the system is not Windows, and a Mac has none.
/// </summary>
internal sealed class SshCipher : EncryptionAlgorithm
{
    internal static readonly SshCipher Aes256Gcm = new();

    private const int NonceBytes = 12;
    private const int FixedBytes = 4;
    private const int TagBytes = 16;

    private SshCipher()
        : base("aes256-gcm@openssh.com", "AES", CipherMode.ECB, 256)
    {
    }

    /// <inheritdoc/>
    public override bool IsAvailable => AesGcm.IsSupported;

    /// <inheritdoc/>
    public override ICipher CreateCipher(bool isEncryption, SshBuffer key, SshBuffer iv) =>
        new OneWay(isEncryption, new AesGcm(key.Span, TagBytes), iv.Span[..NonceBytes].ToArray(), BlockLength);

    /// <summary>
    /// The packets in one direction. The library asks for the tag after a packet was encrypted,
    /// and hands it over before one is decrypted.
    /// </summary>
    private sealed class OneWay(bool encrypts, AesGcm aes, byte[] nonce, int blockLength) : ICipher, IMessageSigner, IMessageVerifier
    {
        private readonly byte[] _tag = new byte[TagBytes];

        public int BlockLength => blockLength;

        public int DigestLength => TagBytes;

        public bool EncryptThenMac => false;

        public bool AuthenticatedEncryption => true;

        public void Transform(SshBuffer input, SshBuffer output)
        {
            // The length goes ahead of the packet, readable, and is vouched for all the same.
            Span<byte> length = stackalloc byte[sizeof(int)];
            BinaryPrimitives.WriteInt32BigEndian(length, input.Count);
            if (encrypts) aes.Encrypt(nonce, input.Span, output.Span, _tag, length);
            else aes.Decrypt(nonce, input.Span, _tag, output.Span, length);

            // The rest of the nonce counts the packets.
            var count = nonce.AsSpan(FixedBytes);
            BinaryPrimitives.WriteUInt64BigEndian(count, unchecked(BinaryPrimitives.ReadUInt64BigEndian(count) + 1));
        }

        public void Sign(SshBuffer data, SshBuffer signature) => _tag.CopyTo(signature.Span);

        /// <summary>Only takes the tag: a packet that does not go with it is refused when it is decrypted.</summary>
        public bool Verify(SshBuffer data, SshBuffer signature)
        {
            signature.Span.CopyTo(_tag);
            return true;
        }

        public void Dispose() => aes.Dispose();
    }
}
