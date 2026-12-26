//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using Microsoft.DevTunnels.Ssh;
using Microsoft.DevTunnels.Ssh.Algorithms;
using Provide.Uterm.SshLogin;
using AesGcm = System.Security.Cryptography.AesGcm;
using SshBuffer = Microsoft.DevTunnels.Ssh.Buffer;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>What the gateway offers to speak, as it stands on the wire, and what it lets nobody speak.</summary>
public sealed class SshCipherTests : IAsyncLifetime
{
    private const string Macs = "hmac-sha2-512-etm@openssh.com,hmac-sha2-256-etm@openssh.com,hmac-sha2-512,hmac-sha2-256";
    private const byte KeyExchangeInit = 20;

    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(30);
    private static readonly GatewayTimes Times = new(TimeSpan.FromSeconds(20), 30, new(TimeSpan.FromSeconds(20), TimeSpan.FromMilliseconds(10), TimeSpan.FromSeconds(60)));

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-cipher-").FullName;
    private readonly CancellationTokenSource _stop = new();
    private Desk _desk = null!;
    private ServerClient _server = null!;
    private int _port;
    private Task _serving = Task.CompletedTask;

    public async Task InitializeAsync()
    {
        _desk = await Desk.OpenAsync();
        var keys = GatewayKeys.Create(Path.Combine(_directory, "office"));
        _server = _desk.Client(keys.PassKey);
        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        _port = ((IPEndPoint)listener.LocalEndpoint).Port;
        _serving = new SshGateway(_server, keys, Times).ServeAsync(listener, _stop.Token);
    }

    public async Task DisposeAsync()
    {
        await _stop.CancelAsync();
        await _serving.WaitAsync(Limit);
        _stop.Dispose();
        _server.Dispose();
        await _desk.DisposeAsync();
        Directory.Delete(_directory, recursive: true);
    }

    /// <summary>The lists of the first message, in the order of RFC 4253, 7.1.</summary>
    private static async Task<string[]> FirstMessageAsync(Stream stream)
    {
        var head = new byte[5];
        await stream.ReadExactlyAsync(head).AsTask().WaitAsync(Limit);
        var packet = new byte[BinaryPrimitives.ReadInt32BigEndian(head) - 1];
        await stream.ReadExactlyAsync(packet).AsTask().WaitAsync(Limit);
        Assert.Equal(KeyExchangeInit, packet[0]);
        var lists = new string[10];
        var at = 1 + 16;
        for (var one = 0; one < lists.Length; one++)
        {
            var length = BinaryPrimitives.ReadInt32BigEndian(packet.AsSpan(at));
            lists[one] = Encoding.ASCII.GetString(packet, at + 4, length);
            at += 4 + length;
        }

        return lists;
    }

    private static async Task<string> LineAsync(Stream stream)
    {
        var line = new StringBuilder();
        var one = new byte[1];
        while (one[0] != '\n')
        {
            await stream.ReadExactlyAsync(one).AsTask().WaitAsync(Limit);
            line.Append((char)one[0]);
        }

        return line.ToString();
    }

    [Fact]
    public async Task The_first_message_names_this_and_nothing_else()
    {
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, _port);
        var stream = client.GetStream();
        await stream.WriteAsync("SSH-2.0-test\r\n"u8.ToArray());
        Assert.StartsWith("SSH-2.0-", await LineAsync(stream), StringComparison.Ordinal);
        Assert.Equal(
            [
                "ecdh-sha2-nistp384,ecdh-sha2-nistp256,ext-info-s",
                "ssh-ed25519",
                "aes256-gcm@openssh.com",
                "aes256-gcm@openssh.com",
                Macs,
                Macs,
                "none",
                "none",
                "",
                "",
            ],
            await FirstMessageAsync(stream));
    }

    [Fact]
    public async Task Who_does_not_speak_the_one_cipher_does_not_get_in()
    {
        var spoken = new SshSessionConfiguration(useSecurity: true);
        spoken.KeyExchangeAlgorithms.Clear();
        spoken.KeyExchangeAlgorithms.Add(SshKeyExchange.P256);
        spoken.PublicKeyAlgorithms.Clear();
        spoken.PublicKeyAlgorithms.Add(new SshSignatures.Algorithm("ssh-ed25519", "ssh-ed25519"));
        spoken.EncryptionAlgorithms.Clear();
        spoken.EncryptionAlgorithms.Add(SshAlgorithms.Encryption.Aes256Ctr);
        using var session = new SshClientSession(spoken, new System.Diagnostics.TraceSource("test", System.Diagnostics.SourceLevels.Off));
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, _port);
        await Assert.ThrowsAsync<Microsoft.DevTunnels.Ssh.SshConnectionException>(() => session.ConnectAsync(client.GetStream()).WaitAsync(Limit));
        Assert.Empty(_desk.Passes);
    }

    [Fact]
    public void A_packet_is_what_the_cipher_makes_of_it_and_is_taken_once_and_in_its_order()
    {
        byte[] key = [.. Enumerable.Range(0, 32).Select(one => (byte)one)];
        byte[] iv = [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0xFF, 9, 9, 9, 9];
        using var sends = SshCipher.Aes256Gcm.CreateCipher(true, SshBuffer.From(key), SshBuffer.From(iv));
        using var takes = SshCipher.Aes256Gcm.CreateCipher(false, SshBuffer.From(key), SshBuffer.From(iv));
        using var aes = new AesGcm(key, 16);
        Assert.Equal((16, 16, false, true), (sends.BlockLength, ((IMessageSigner)sends).DigestLength, ((IMessageSigner)sends).EncryptThenMac, ((IMessageSigner)sends).AuthenticatedEncryption));
        var packets = new List<(SshBuffer Packet, SshBuffer Tag)>();
        foreach (byte[] nonce in new byte[][] { [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0xFF], [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 1, 0] })
        {
            var packet = SshBuffer.From(new byte[32]);
            var tag = new SshBuffer(16);
            sends.Transform(packet, packet);
            ((IMessageSigner)sends).Sign(packet, tag);
            packets.Add((packet, tag));
            var opened = new byte[32];
            aes.Decrypt(nonce, packet.Span, tag.Span, opened, [0, 0, 0, 32]);
            Assert.Equal(new byte[32], opened);
        }

        Assert.Equal(new byte[32], Opened(packets[0]));
        Assert.Throws<AuthenticationTagMismatchException>(() => Opened(packets[0]));
        Assert.Throws<AuthenticationTagMismatchException>(() => Opened((packets[1].Packet, packets[0].Tag)));
        Assert.Equal(new byte[32], Opened(packets[1]));

        byte[] Opened((SshBuffer Packet, SshBuffer Tag) one)
        {
            Assert.True(((IMessageVerifier)takes).Verify(one.Packet, one.Tag));
            var output = new SshBuffer(one.Packet.Count);
            takes.Transform(one.Packet, output);
            return output.ToArray();
        }
    }
}
