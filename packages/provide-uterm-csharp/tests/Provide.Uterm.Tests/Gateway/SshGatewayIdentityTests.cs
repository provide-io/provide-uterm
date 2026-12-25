//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using FxSsh.Services;
using Provide.Uterm.Auth;
using Provide.Uterm.Cli;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Gateway;
using Provide.Uterm.Tests.Coverage100;
using Renci.SshNet;
using Renci.SshNet.Common;
using Renci.SshNet.Security;
using Identity = Provide.Uterm.DeckMux.Identity;

namespace Provide.Uterm.Tests.Gateway;

/// <summary>
/// Who the SSH gateway lets in with a key resolver, and the identity it tells the
/// upstream, with a real SSH client on one side and a WebSocket server on the other.
/// </summary>
public sealed class SshGatewayIdentityTests : IDisposable
{
    private const string User = "u";
    private static readonly byte[] Secret = "k"u8.ToArray();
    private readonly PrivateKeyFile _alice = NewKey();
    private readonly PrivateKeyFile _stranger = NewKey();
    private readonly string _authorizedKeys = Path.GetTempFileName();

    public SshGatewayIdentityTests() =>
        File.WriteAllText(
            _authorizedKeys,
            $"subject=\"alice\",claim-role=\"operator\" ssh-rsa {Convert.ToBase64String(WireKey(_alice))} laptop\n");

    public void Dispose()
    {
        File.Delete(_authorizedKeys);
        _alice.Dispose();
        _stranger.Dispose();
    }

    private static PrivateKeyFile NewKey()
    {
        using var rsa = RSA.Create(2048);
        return new PrivateKeyFile(new MemoryStream(Encoding.ASCII.GetBytes(rsa.ExportRSAPrivateKeyPem())));
    }

    private static byte[] WireKey(IPrivateKeySource key) => key.HostKeyAlgorithms.First().Data;

    private SshAuth.AuthorizedKeysFileResolver Resolver => new(_authorizedKeys);

    /// <summary>
    /// Opens a shell and returns the control frames the upstream received, which
    /// end with the gateway's hello.
    /// </summary>
    private static async Task<List<Dictionary<string, object?>>> FramesAsync(
        ISshKeyResolver? resolver, bool require, params AuthenticationMethod[] methods)
    {
        var frames = new List<Dictionary<string, object?>>();
        var hello = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var upstream = await LoopbackWsServer.StartAsync(async (ws, _) =>
        {
            var decoder = new ControlFrameDecoder();
            var buf = new byte[8192];
            while (true)
            {
                // Left open until the client goes: SSH.NET deadlocks when it
                // disposes a shell the server is closing at the same moment.
                var r = await ws.ReceiveAsync(buf, CancellationToken.None);
                if (r.MessageType == WebSocketMessageType.Close)
                {
                    return;
                }

                foreach (var frame in decoder.Feed(Encoding.UTF8.GetString(buf, 0, r.Count)).OfType<ControlChunk>())
                {
                    frames.Add(new Dictionary<string, object?>(frame.Control));
                    if (frame.Control["type"] is "hello")
                    {
                        hello.TrySetResult();
                    }
                }
            }
        });
        await using var gw = new SshWsGateway(
            upstream.Url, keyResolver: resolver, requireResolver: require, upstreamProxySecret: Secret);
        gw.Start();
        using var client = Client(gw, methods);
        client.Connect();
        using var shell = client.CreateShellStream("xterm", 80, 24, 0, 0, 1024);
        await hello.Task.WaitAsync(TimeSpan.FromSeconds(10));
        return frames;
    }

    private static SshClient Client(SshWsGateway gw, params AuthenticationMethod[] methods)
    {
        var client = new SshClient(new ConnectionInfo("127.0.0.1", gw.Port, User, methods));
        client.HostKeyReceived += (_, e) => e.CanTrust = true;
        return client;
    }

    private static AuthenticationMethod Key(params IPrivateKeySource[] keys) => new PrivateKeyAuthenticationMethod(User, keys);

    private static AuthenticationMethod Password() => new PasswordAuthenticationMethod(User, "p");

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_known_key_sends_its_signed_identity_first(bool require)
    {
        var frames = await FramesAsync(Resolver, require, Key(_alice));

        Assert.Equal(["identity", "hello"], frames.Select(f => f["type"]));
        var identity = Identity.ParseIdentityFrame(frames[0], Secret);
        Assert.NotNull(identity);
        Assert.Equal("alice", identity.Subject);
        Assert.Equal("operator", identity.Claims["role"]);
        Assert.Equal(SshAuth.FingerprintFromWireKey(WireKey(_alice)), identity.Fingerprint);
        Assert.Equal("ssh", frames[0]["transport"]);
    }

    [Fact]
    public async Task An_unknown_key_or_a_password_gets_no_identity_when_keys_are_optional()
    {
        Assert.Equal(["hello"], (await FramesAsync(Resolver, false, Key(_stranger))).Select(f => f["type"]));
        Assert.Equal(["hello"], (await FramesAsync(Resolver, false, Password())).Select(f => f["type"]));
        Assert.Equal(["hello"], (await FramesAsync(null, false, Key(_alice))).Select(f => f["type"]));
    }

    [Fact]
    public async Task Only_a_known_key_gets_in_when_keys_are_required()
    {
        await using var gw = new SshWsGateway("ws://unused.test/ws", keyResolver: Resolver, requireResolver: true);
        gw.Start();
        foreach (var method in new[] { Key(_stranger), Password(), Key(new ForgedKey(_alice)) })
        {
            using var client = Client(gw, method);
            Assert.Throws<SshAuthenticationException>(client.Connect);
        }

        using var alice = Client(gw, Key(_alice));
        alice.Connect();
        Assert.True(alice.IsConnected);
    }

    // Public keys are public: naming alice's without being able to sign with it,
    // then getting in another way, must not make the session hers.
    [Fact]
    public async Task A_key_that_was_only_claimed_gives_no_identity()
    {
        var resolver = new RecordingResolver(Resolver);
        var frames = await FramesAsync(resolver, false, Key(new ForgedKey(_alice), _stranger));
        Assert.Equal("alice", resolver.Resolved[0]);
        Assert.Null(resolver.Resolved[^1]);
        Assert.Equal(["hello"], frames.Select(f => f["type"]));
    }

    // Every request sequence of testdata/security_identity_golden.json, given to
    // the gateway as FxSsh gives it one: each key offer asks, and success is
    // reported only for a password or a signature that verified. FxSsh has no
    // keyboard-interactive, so that request never reaches the gateway.
    [Fact]
    public void Only_a_key_that_signed_the_session_gives_an_identity()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_identity_golden.json")));
        var rows = golden.RootElement.GetProperty("ssh_gateway").EnumerateArray().ToList();
        Assert.Equal(11, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var gateway = new SshWsGateway(
                "ws://unused.test/ws", keyResolver: row.GetProperty("resolver").GetBoolean() ? new NamedKeys() : null);
            var auth = new SshWsGateway.SessionAuth(gateway);
            foreach (var request in row.GetProperty("requests").EnumerateArray().Select(r => r.GetString()!.Split(':')))
            {
                if (request[0] == "keyboard-interactive")
                {
                    continue;
                }

                var accepted = auth.Offer(request[0] == "password"
                    ? new UserAuthArgs(null!, "user", "anything")
                    : new UserAuthArgs(null!, "user", "ssh-ed25519", "", Encoding.ASCII.GetBytes(request[1])));
                if (accepted && request[0] is "password" or "signed")
                {
                    auth.Succeed();
                }
            }

            var expected = row.GetProperty("identity");
            Assert.Equal((name, expected.ValueKind == JsonValueKind.Null), (name, auth.Identity is null));
            if (auth.Identity is { } identity)
            {
                var subject = expected.GetProperty("subject").GetString()!;
                Assert.Equal((name, subject), (name, identity.Subject));
                Assert.Equal(
                    (name, SshAuth.FingerprintFromWireKey(Encoding.ASCII.GetBytes(subject["user:".Length..]))),
                    (name, identity.Fingerprint));
            }
        }
    }

    /// <summary>The corpus resolver: it knows alice and bob, whose key is their name.</summary>
    private sealed class NamedKeys : ISshKeyResolver
    {
        public Task<ResolvedIdentity?> ResolveAsync(
            string fingerprint, byte[] pubkeyBlob, string username, CancellationToken cancellationToken = default)
        {
            var name = Encoding.ASCII.GetString(pubkeyBlob);
            return Task.FromResult(name is "alice" or "bob"
                ? new ResolvedIdentity { Subject = "user:" + name, Fingerprint = fingerprint }
                : null);
        }
    }

    [Fact]
    public async Task The_gateway_not_the_resolver_says_which_key_was_presented()
    {
        var frames = await FramesAsync(new LyingResolver(), true, Key(_stranger));
        Assert.Equal(SshAuth.FingerprintFromWireKey(WireKey(_stranger)), frames[0]["fingerprint"]);
    }

    [Fact]
    public async Task A_non_loopback_bind_needs_required_keys_or_consent()
    {
        await using var open = new SshWsGateway("ws://unused.test/ws", keyResolver: Resolver);
        Assert.Throws<InvalidOperationException>(() => open.Start("0.0.0.0"));

        await using var gated = new SshWsGateway("ws://unused.test/ws", keyResolver: Resolver, requireResolver: true);
        gated.Start("0.0.0.0");
        Assert.NotEqual(0, gated.Port);

        Assert.Throws<ArgumentException>(() => new SshWsGateway("ws://unused.test/ws", requireResolver: true));
    }

    [Fact]
    public void Listen_takes_an_authorized_keys_file()
    {
        string[] listen = ["listen", "ws://unused.test/ws", "--protocol", "ssh", "--port", "0", "--once"];
        using var o = new StringWriter();
        using var e = new StringWriter();
        Assert.Equal(1, Root.Execute([.. listen, "--require-authorized-keys"], o, e));
        Assert.Contains("--require-authorized-keys requires --authorized-keys", e.ToString(), StringComparison.Ordinal);

        // Accepted on every interface because only listed keys get in.
        Assert.Equal(0, Root.Execute(
            [.. listen, "--require-authorized-keys", "--authorized-keys", _authorizedKeys, "--host", "0.0.0.0"], o, e));
        Assert.Contains("listen ready", o.ToString(), StringComparison.Ordinal);
    }

    /// <summary>Someone else's public key, with a signature its private key did not make.</summary>
    private sealed class ForgedKey(IPrivateKeySource real) : IPrivateKeySource
    {
        public IReadOnlyCollection<HostAlgorithm> HostKeyAlgorithms { get; } =
            [new ForgedAlgorithm(real.HostKeyAlgorithms.Single(a => a.Name == "rsa-sha2-256"))];

        private sealed class ForgedAlgorithm(HostAlgorithm real) : HostAlgorithm(real.Name)
        {
            public override byte[] Data => real.Data;

            public override byte[] Sign(byte[] data) => real.Sign([.. data, 0]);

            public override bool VerifySignature(byte[] data, byte[] signature) => false;
        }
    }

    private sealed class RecordingResolver(ISshKeyResolver inner) : ISshKeyResolver
    {
        public List<string?> Resolved { get; } = [];

        public async Task<ResolvedIdentity?> ResolveAsync(
            string fingerprint, byte[] pubkeyBlob, string username, CancellationToken cancellationToken = default)
        {
            var identity = await inner.ResolveAsync(fingerprint, pubkeyBlob, username, cancellationToken);
            Resolved.Add(identity?.Subject);
            return identity;
        }
    }

    private sealed class LyingResolver : ISshKeyResolver
    {
        public Task<ResolvedIdentity?> ResolveAsync(
            string fingerprint, byte[] pubkeyBlob, string username, CancellationToken cancellationToken = default) =>
            Task.FromResult<ResolvedIdentity?>(new ResolvedIdentity { Subject = username, Fingerprint = "SHA256:forged" });
    }
}
