//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Org.BouncyCastle.Asn1.Pkcs;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Utilities;
using Org.BouncyCastle.Security;
using Provide.Uterm.Transports;
using Renci.SshNet;
using Renci.SshNet.Security;

namespace Provide.Uterm.Tests.Coverage100;

/// <summary>
/// The SSH client transport against a server on this machine: auth and host-key
/// policy, the relay, and both sides closing.
/// </summary>
public sealed class Coverage100SshTests
{

    private static ConnectOptions Ssh(string user = "u", string? password = "p", bool insecure = true, List<string>? knownHosts = null, SshKeyAuth? key = null) =>
        new()
        {
            Ssh = new SshOptions
            {
                User = user,
                Password = password,
                InsecureSkipHostKeyVerify = insecure,
                KnownHostsFiles = knownHosts ?? new(),
                Keys = key is null ? [] : [key],
            },
        };

    private static async Task<string> ReadUntilAsync(SshTransport tr, string want, int maxBytes = 256)
    {
        var got = new StringBuilder();
        while (!got.ToString().Contains(want, StringComparison.Ordinal))
        {
            var chunk = await tr.ReceiveAsync(maxBytes, TimeSpan.FromSeconds(10));
            Assert.InRange(chunk.Length, 0, maxBytes);
            got.Append(Encoding.UTF8.GetString(chunk));
        }

        return got.ToString();
    }

    [Fact]
    public async Task Ssh_relays_until_the_far_side_closes()
    {
        using var server = new LoopbackSshServer();

        var tr = new SshTransport();
        await tr.ConnectAsync("127.0.0.1", server.Port, Ssh());
        Assert.True(tr.IsConnected());
        Assert.Empty(await tr.ReceiveAsync(16, TimeSpan.FromMilliseconds(20))); // idle: times out empty
        await tr.SendAsync("hello"u8.ToArray());
        // Read back two bytes at a time: the rest of each chunk carries over.
        Assert.Contains("hello", await ReadUntilAsync(tr, "hello", maxBytes: 2), StringComparison.Ordinal);

        // The server closes the channel, which the transport reads as the remote
        // ending the connection.
        await tr.SendAsync("bye"u8.ToArray());
        var closed = await Assert.ThrowsAsync<TransportClosedException>(async () =>
        {
            while (true)
            {
                await tr.ReceiveAsync(256, TimeSpan.FromSeconds(10));
            }
        });
        Assert.StartsWith("connection closed by remote", closed.Message, StringComparison.Ordinal);
        Assert.Equal(CloseInitiator.Remote, closed.Close.Initiator);
        await Assert.ThrowsAnyAsync<Exception>(() => tr.SendAsync("late"u8.ToArray()));

        tr.Dispose();
        Assert.False(tr.IsConnected());
        await Assert.ThrowsAnyAsync<Exception>(() => tr.ReceiveAsync(1, TimeSpan.FromSeconds(1)));
    }

    [Fact]
    public async Task Ssh_connector_starts_a_live_session_and_relays_input()
    {
        using var server = new LoopbackSshServer();
        var connector = new Connectors.SshConnector("127.0.0.1", server.Port, Ssh());
        await connector.StartAsync();
        Assert.True(connector.IsConnected());
        await connector.HandleInputAsync("x");
        await connector.StopAsync();
        Assert.False(connector.IsConnected());
    }

    [Fact]
    public async Task Ssh_key_auth_with_and_without_a_passphrase()
    {
        using var server = new LoopbackSshServer();
        using var rsa = RSA.Create(2048);

        var plain = new SshTransport();
        await plain.ConnectAsync("127.0.0.1", server.Port, Ssh(password: null, key: new SshKeyAuth { PrivateKeyPem = Encoding.UTF8.GetBytes(rsa.ExportRSAPrivateKeyPem()) }));
        Assert.True(plain.IsConnected());
        await plain.DisconnectAsync();

        var pbe = new PbeParameters(PbeEncryptionAlgorithm.Aes256Cbc, HashAlgorithmName.SHA256, 1000);
        var locked = new SshTransport();
        await locked.ConnectAsync("127.0.0.1", server.Port, Ssh(password: null, key: new SshKeyAuth
        {
            PrivateKeyPem = Encoding.UTF8.GetBytes(rsa.ExportEncryptedPkcs8PrivateKeyPem("pw", pbe)),
            Passphrase = "pw"u8.ToArray(),
        }));
        Assert.True(locked.IsConnected());
        await locked.DisconnectAsync();
    }

    /// <summary>The key itself, whether its file is in the form of PKCS #8, locked or not, or in that of OpenSSH.</summary>
    [Fact]
    public void An_ed25519_key_is_the_same_in_every_kind_of_file()
    {
        const string Plain = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB\n-----END PRIVATE KEY-----\n"; // pragma: allowlist secret
        var key = PrivateKeyFactory.CreateKey(Convert.FromBase64String(Plain.Split('\n')[1]));
        using var ssh = SshTransport.PrivateKey(new SshKeyAuth
        {
            PrivateKeyPem = Encoding.ASCII.GetBytes(PemEncoding.WriteString("OPENSSH PRIVATE KEY", OpenSshPrivateKeyUtilities.EncodePrivateKey(key))),
        });
        var expected = ((KeyHostAlgorithm)ssh.HostKeyAlgorithms.First()).Data;
        Assert.Equal(((Ed25519PrivateKeyParameters)key).GeneratePublicKey().GetEncoded(), expected[^32..]);

        using var plain = SshTransport.PrivateKey(new SshKeyAuth { PrivateKeyPem = Encoding.ASCII.GetBytes(Plain) });
        Assert.Equal(expected, ((KeyHostAlgorithm)plain.HostKeyAlgorithms.First()).Data);

        var sealedKey = PrivateKeyFactory.EncryptKey(PkcsObjectIdentifiers.PbeWithShaAnd3KeyTripleDesCbc, "pw".ToCharArray(), [1, 2, 3, 4, 5, 6, 7, 8], 1000, key);
        using var opened = SshTransport.PrivateKey(new SshKeyAuth
        {
            PrivateKeyPem = Encoding.ASCII.GetBytes(PemEncoding.WriteString("ENCRYPTED PRIVATE KEY", sealedKey)),
            Passphrase = "pw"u8.ToArray(),
        });
        Assert.Equal(expected, ((KeyHostAlgorithm)opened.HostKeyAlgorithms.First()).Data);
    }

    [Fact]
    public async Task Ssh_requires_a_user_and_a_host_key_policy()
    {
        var tr = new SshTransport();
        await Assert.ThrowsAsync<ArgumentException>(() => tr.ConnectAsync("127.0.0.1", 1, Ssh(user: "")));
        var none = await Assert.ThrowsAsync<InvalidOperationException>(() => tr.ConnectAsync("127.0.0.1", 1, Ssh(insecure: false)));
        Assert.Contains("set KnownHostsFiles", none.Message, StringComparison.Ordinal);
        var missing = await Assert.ThrowsAsync<InvalidOperationException>(
            () => tr.ConnectAsync("127.0.0.1", 1, Ssh(insecure: false, knownHosts: new() { Path.Combine(Path.GetTempPath(), "c100-no-such-known-hosts") })));
        Assert.Contains("no readable known_hosts", missing.Message, StringComparison.Ordinal);
        Assert.False(tr.IsConnected());
    }

    private sealed class FailingStream(Exception error) : MemoryStream
    {
        public override int Read(byte[] buffer, int offset, int count) => throw error;
    }

    [Fact]
    public async Task The_shell_drain_ends_its_queue_with_the_end_or_the_failure()
    {
        var tr = new SshTransport();
        var ok = System.Threading.Channels.Channel.CreateUnbounded<byte[]>();
        tr.DrainShell(new MemoryStream("ab"u8.ToArray()), ok.Writer);
        Assert.Equal("ab"u8.ToArray(), await ok.Reader.ReadAsync());
        Assert.False(await ok.Reader.WaitToReadAsync()); // completed cleanly

        // A session failure is reported the way a receive reports it...
        var lost = System.Threading.Channels.Channel.CreateUnbounded<byte[]>();
        tr.DrainShell(new FailingStream(new IOException("channel reset")), lost.Writer);
        var ex = await Assert.ThrowsAsync<TransportClosedException>(async () => await lost.Reader.WaitToReadAsync());
        Assert.StartsWith("connection lost", ex.Message, StringComparison.Ordinal);
        Assert.Equal(CloseInitiator.Unknown, ex.Close.Initiator);
        Assert.IsType<IOException>(ex.InnerException);

        // ...anything else is passed through as is.
        var odd = System.Threading.Channels.Channel.CreateUnbounded<byte[]>();
        tr.DrainShell(new FailingStream(new InvalidOperationException("odd")), odd.Writer);
        await Assert.ThrowsAsync<InvalidOperationException>(async () => await odd.Reader.WaitToReadAsync());
    }

    [Fact]
    public async Task A_read_pending_across_our_own_disconnect_reports_a_local_close()
    {
        using var server = new LoopbackSshServer();
        var tr = new SshTransport();
        await tr.ConnectAsync("127.0.0.1", server.Port, Ssh());
        var pending = tr.ReceiveAsync(16, TimeSpan.FromSeconds(30));
        await tr.DisconnectAsync();
        var ex = await Assert.ThrowsAsync<TransportClosedException>(() => pending.WaitAsync(TimeSpan.FromSeconds(10)));
        Assert.Equal(CloseInitiator.Local, ex.Close.Initiator);
    }

    [Fact]
    public async Task A_read_pending_when_the_server_goes_away_reports_the_connection_gone()
    {
        using var server = new LoopbackSshServer();
        var tr = new SshTransport();
        await tr.ConnectAsync("127.0.0.1", server.Port, Ssh());
        var pending = tr.ReceiveAsync(16, TimeSpan.FromSeconds(30));
        server.Stop();
        var ex = await Assert.ThrowsAsync<TransportClosedException>(() => pending.WaitAsync(TimeSpan.FromSeconds(10)));
        Assert.NotEqual(CloseInitiator.Local, ex.Close.Initiator);
        tr.Dispose();
    }

    [Fact]
    public async Task Ssh_trusts_exactly_the_host_keys_in_known_hosts()
    {
        using var server = new LoopbackSshServer();

        // Learn the server's host key the way ssh-keyscan would.
        string? keyName = null;
        byte[]? key = null;
        using (var probe = new SshClient("127.0.0.1", server.Port, "u", "p"))
        {
            probe.HostKeyReceived += (_, e) =>
            {
                keyName = e.HostKeyName;
                key = e.HostKey;
                e.CanTrust = true;
            };
            probe.Connect();
            probe.Disconnect();
        }

        var dir = Directory.CreateTempSubdirectory("c100-known-hosts-");
        try
        {
            var good = Path.Combine(dir.FullName, "good");
            await File.WriteAllTextAsync(good, $"[127.0.0.1]:{server.Port} {keyName} {Convert.ToBase64String(key!)}\n");
            var trusted = new SshTransport();
            await trusted.ConnectAsync("127.0.0.1", server.Port, Ssh(insecure: false, knownHosts: new() { good }));
            Assert.True(trusted.IsConnected());
            await trusted.DisconnectAsync();

            var other = Path.Combine(dir.FullName, "other");
            await File.WriteAllTextAsync(other, $"[127.0.0.1]:{server.Port} {keyName} {Convert.ToBase64String([.. key!, 1])}\n");
            var refused = new SshTransport();
            var ex = await Assert.ThrowsAsync<InvalidOperationException>(
                () => refused.ConnectAsync("127.0.0.1", server.Port, Ssh(insecure: false, knownHosts: new() { other })));
            Assert.Contains("host key verification failed", ex.Message, StringComparison.Ordinal);
            Assert.False(refused.IsConnected());
        }
        finally
        {
            dir.Delete(recursive: true);
        }
    }
}
