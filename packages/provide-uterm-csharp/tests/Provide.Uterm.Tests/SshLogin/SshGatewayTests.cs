//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Security.Claims;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.DevTunnels.Ssh;
using Microsoft.DevTunnels.Ssh.Algorithms;
using Microsoft.DevTunnels.Ssh.IO;
using Microsoft.DevTunnels.Ssh.Messages;
using Org.BouncyCastle.Crypto;
using Org.BouncyCastle.Crypto.Generators;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Utilities;
using Org.BouncyCastle.Security;
using Provide.Uterm.Audit;
using Provide.Uterm.Defaults;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.SshLogin;
using Renci.SshNet;
using Renci.SshNet.Common;
using static Provide.Uterm.Tests.SecurityCorpus;
using ISigner = Microsoft.DevTunnels.Ssh.Algorithms.ISigner;
using IVerifier = Microsoft.DevTunnels.Ssh.Algorithms.IVerifier;
using SshBuffer = Microsoft.DevTunnels.Ssh.Buffer;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>A gateway on a port of its own, and three SSH clients at it: SSH.NET, that of the system, and one that says what a test wants.</summary>
public sealed partial class SshGatewayTests : IAsyncLifetime
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(30);
    private static readonly GatewayTimes Quick = new(TimeSpan.FromSeconds(20), 30, new(TimeSpan.FromSeconds(20), TimeSpan.FromMilliseconds(10), TimeSpan.FromSeconds(60)));

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-ssh-").FullName;
    private readonly CancellationTokenSource _stop = new();
    private readonly List<IDisposable> _open = [];
    private Desk _desk = null!;
    private GatewayKeys _keys = null!;
    private int _port;
    private Task _serving = Task.CompletedTask;

    public async Task InitializeAsync()
    {
        _desk = await Desk.OpenAsync();
        _keys = GatewayKeys.Create(Path.Combine(_directory, "office"));
    }

    public async Task DisposeAsync()
    {
        foreach (var one in _open) one.Dispose();
        await _stop.CancelAsync();
        await _serving.WaitAsync(Limit);
        _stop.Dispose();
        await _desk.DisposeAsync();
        Directory.Delete(_directory, recursive: true);
    }

    private T Open<T>(T one)
        where T : IDisposable
    {
        _open.Add(one);
        return one;
    }

    private void Serve(GatewayTimes? times = null)
    {
        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        _port = ((IPEndPoint)listener.LocalEndpoint).Port;
        _serving = new SshGateway(Open(_desk.Client(_keys.PassKey)), _keys, times ?? Quick).ServeAsync(listener, _stop.Token);
    }

    // --- keys ---

    private static AsymmetricKeyParameter NewKey(string type)
    {
        var random = new SecureRandom();
        if (type == "ed25519") return new Ed25519PrivateKeyParameters(random);
        if (type.StartsWith("rsa", StringComparison.Ordinal))
        {
            var rsa = new RsaKeyPairGenerator();
            rsa.Init(new RsaKeyGenerationParameters(Org.BouncyCastle.Math.BigInteger.ValueOf(65537), random, int.Parse(type[3..]), 80));
            return rsa.GenerateKeyPair().Private;
        }

        var curve = new ECKeyPairGenerator("ECDSA");
        curve.Init(new ECKeyGenerationParameters(Org.BouncyCastle.Asn1.X9.X962NamedCurves.GetOid(type) ?? Org.BouncyCastle.Asn1.Sec.SecNamedCurves.GetOid(type), random));
        return curve.GenerateKeyPair().Private;
    }

    private static string FingerprintOf(AsymmetricKeyParameter key)
    {
        AsymmetricKeyParameter known = key switch
        {
            Ed25519PrivateKeyParameters one => one.GeneratePublicKey(),
            RsaPrivateCrtKeyParameters one => new RsaKeyParameters(false, one.Modulus, one.PublicExponent),
            ECPrivateKeyParameters one => new ECPublicKeyParameters("ECDSA", one.Parameters.G.Multiply(one.D), one.PublicKeyParamSet),
            _ => throw new ArgumentException("no such key"),
        };
        return SshPublicKey.FingerprintOf(OpenSshPublicKeyUtilities.EncodePublicKey(known));
    }

    private static string PemOf(AsymmetricKeyParameter key) =>
        PemEncoding.WriteString(
            key switch { Ed25519PrivateKeyParameters => "OPENSSH PRIVATE KEY", RsaKeyParameters => "RSA PRIVATE KEY", _ => "EC PRIVATE KEY" },
            OpenSshPrivateKeyUtilities.EncodePrivateKey(key)) + "\n";

    // --- SSH.NET, which is another implementation ---

    private SshClient Client(IEnumerable<AsymmetricKeyParameter> keys, StringBuilder? banner = null, string user = "demo", string? host = null)
    {
        var files = keys.Select(key => (IPrivateKeySource)Open(new PrivateKeyFile(new MemoryStream(Encoding.ASCII.GetBytes(PemOf(key)))))).ToArray();
        var client = Open(new SshClient(new ConnectionInfo(host ?? "127.0.0.1", _port, user, new PrivateKeyAuthenticationMethod(user, files)) { Timeout = Limit }));
        client.HostKeyReceived += (_, offered) => offered.CanTrust = $"SHA256:{offered.FingerPrintSHA256}" == _keys.HostKeyFingerprint;
        client.ConnectionInfo.AuthenticationBanner += (_, said) => banner?.Append(said.BannerMessage);
        return client;
    }

    [Theory]
    [InlineData("ed25519")]
    [InlineData("prime256v1")]
    [InlineData("secp384r1")]
    [InlineData("secp521r1")]
    [InlineData("rsa3072")]
    public async Task Who_holds_a_known_key_is_in_a_shell(string type)
    {
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, "\u001b[38;2;255;0;0mhere");
            await Desk.Say(socket, "you typed " + await Desk.HearAsync(socket));
            await Desk.Close(socket, 1000);
        };
        Serve();
        var key = NewKey(type);
        var client = Client([key]);
        await client.ConnectAsync(CancellationToken.None);
        var shell = Open(client.CreateShellStream("xterm-256color", 80, 3, 0, 0, 4096));
        Assert.NotNull(shell.Expect("[38;5;196mhere", Limit));
        shell.Write("ls\r");
        Assert.NotNull(shell.Expect("you typed ls\r", Limit));
        Assert.Equal([GatewayPass.ActKey, GatewayPass.ActSessions, GatewayPass.ActOpen], _desk.Passes.Select(pass => pass.Act));
        Assert.All(_desk.Passes, pass => Assert.Equal((FingerprintOf(key), "127.0.0.1"), (pass.Fingerprint, pass.Address)));
    }

    [Theory]
    [InlineData(200, """{"known":false}""", "The key {0} is not known here, or its holder has not signed in for a while.\r\nSign in and look at {1}/app/ssh-keys\r\n")]
    [InlineData(200, """{"known":"yes"}""", "The server cannot be asked at the moment. Please try again later.\r\n")]
    [InlineData(200, "[]", "The server cannot be asked at the moment. Please try again later.\r\n")]
    [InlineData(401, """{"known":true}""", "The server cannot be asked at the moment. Please try again later.\r\n")]
    [InlineData(503, "{}", "The server cannot be asked at the moment. Please try again later.\r\n")]
    [InlineData(404, "{}", "This server has no SSH login.\r\n")]
    public async Task A_key_that_opens_nothing_is_told_why(int status, string body, string said)
    {
        _desk.Key = _ => (status, body);
        Serve();
        var key = NewKey("ed25519");
        var banner = new StringBuilder();
        await Assert.ThrowsAsync<SshAuthenticationException>(() => Client([key], banner).ConnectAsync(CancellationToken.None));
        Assert.Equal(said.Replace("{0}", FingerprintOf(key), StringComparison.Ordinal).Replace("{1}", _desk.Url, StringComparison.Ordinal), banner.ToString());
    }

    [Fact]
    public async Task A_key_that_is_too_weak_is_not_asked_for_and_the_next_one_is_taken()
    {
        Serve();
        var (weak, good) = (NewKey("rsa2048"), NewKey("ed25519"));
        var banner = new StringBuilder();
        var client = Client([weak, good], banner);
        await client.ConnectAsync(CancellationToken.None);
        Assert.Equal($"The key {FingerprintOf(weak)} cannot be used here: an RSA key needs 3072 to 16384 bits\r\n", banner.ToString());
        Assert.Equal([FingerprintOf(good)], _desk.Passes.Select(pass => pass.Fingerprint));
    }

    [Theory]
    [InlineData(5, true)]
    [InlineData(6, false)]
    public async Task Six_keys_may_be_tried(int unknown, bool comesIn)
    {
        var keys = Enumerable.Range(0, unknown + 1).Select(_ => NewKey("ed25519")).ToArray();
        _desk.Key = pass => (200, pass.Fingerprint == FingerprintOf(keys[^1]) ? """{"known":true}""" : """{"known":false}""");
        Serve();
        var client = Client(keys);
        if (comesIn) await client.ConnectAsync(CancellationToken.None);
        else Assert.Contains("Too many authentication failures", (await Assert.ThrowsAnyAsync<Exception>(() => client.ConnectAsync(CancellationToken.None))).Message, StringComparison.Ordinal);
        Assert.Equal(GatewayConnection.MaxKeysTried, _desk.Passes.Count);
    }

    [Fact]
    public async Task No_more_than_ten_wait_at_the_door_from_one_place()
    {
        Serve(Quick with { Login = TimeSpan.FromSeconds(3) });
        var waiting = new List<TcpClient>();
        for (var at = 0; at < Doorway.MaxWaitingPerAddress; at++)
        {
            waiting.Add(Open(new TcpClient()));
            await waiting[^1].ConnectAsync(IPAddress.Loopback, _port);
            Assert.StartsWith("SSH-2.0-", await FirstLineAsync(waiting[^1]), StringComparison.Ordinal);
        }

        using (var one = new TcpClient())
        {
            await one.ConnectAsync(IPAddress.Loopback, _port);
            Assert.Equal("", await FirstLineAsync(one));
        }

        // Who does not log in in time has to go, and leaves the place to others.
        foreach (var one in waiting) await UntilClosedAsync(one);
        await Client([NewKey("ed25519")]).ConnectAsync(CancellationToken.None);
    }

    private static async Task<string> FirstLineAsync(TcpClient client)
    {
        var line = new StringBuilder();
        var one = new byte[1];
        try
        {
            while (await client.GetStream().ReadAsync(one).AsTask().WaitAsync(Limit) > 0 && one[0] != '\n') line.Append((char)one[0]);
        }
        catch (IOException)
        {
            // Reset.
        }

        return line.ToString();
    }

    private static async Task UntilClosedAsync(TcpClient client)
    {
        var any = new byte[4096];
        try
        {
            while (await client.Client.ReceiveAsync(any).WaitAsync(Limit) > 0)
            {
                // What it says of itself.
            }
        }
        catch (SocketException)
        {
            // Reset.
        }
    }

    [Fact]
    public async Task What_speaks_no_ssh_is_let_go()
    {
        Serve();
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, _port);
        await client.GetStream().WriteAsync(Encoding.ASCII.GetBytes("GET / HTTP/1.1\r\n\r\n" + new string('x', 2000)));
        client.Client.Shutdown(SocketShutdown.Send);
        await UntilClosedAsync(client);
    }

    [Fact]
    public async Task What_goes_wrong_at_the_door_or_in_a_visit_does_not_end_the_gateway()
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        _port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var first = new Queue<Func<TcpClient>>([() => throw new SocketException((int)SocketError.TooManyOpenSockets), () => new TcpClient()]);
        _serving = new SshGateway(Open(_desk.Client(_keys.PassKey)), _keys, Quick).ServeAsync(
            stop => first.TryDequeue(out var one) ? ValueTask.FromResult(one()) : listener.AcceptTcpClientAsync(stop), _stop.Token);

        // Half a character in the name of the person.
        _desk.Person = _ => (200, Desk.OneSession.Replace("alice", "\\ud800", StringComparison.Ordinal));
        var (session, isIn) = await ComeAsync(Plain());
        Assert.True(isIn);
        Assert.Equal(1u, await ExitAsync(session));
        _desk.Person = _ => (200, Desk.OneSession);
        Assert.Equal(0u, await ExitAsync(session));
    }

    [Fact]
    public async Task Nothing_is_shown_to_somebody_who_has_gone()
    {
        Serve();
        var (session, _) = await ComeAsync(Plain());
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        var shell = new GatewayShell(channel, new Allowance(), (_, _) => Task.FromResult(0), () => { }, CancellationToken.None);
        await shell.WriteAsync([], CancellationToken.None);
        channel.Dispose();
        await Assert.ThrowsAsync<LeftException>(() => shell.WriteAsync([1], CancellationToken.None));
        Assert.True(shell.IsOver);
    }

    [Fact]
    public async Task A_gateway_that_stops_ends_every_visit()
    {
        var gone = new TaskCompletionSource<string?>();
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, "here");
            gone.SetResult(await Desk.HearAsync(socket));
        };
        Serve();
        var client = Client([NewKey("ed25519")]);
        await client.ConnectAsync(CancellationToken.None);
        var shell = Open(client.CreateShellStream("vt100", 80, 3, 0, 0, 4096));
        Assert.NotNull(shell.Expect("here", Limit));
        await _stop.CancelAsync();
        await _serving.WaitAsync(Limit);
        Assert.Null(await gone.Task.WaitAsync(Limit));
        using var late = new TcpClient();
        await Assert.ThrowsAnyAsync<SocketException>(() => late.ConnectAsync(IPAddress.Loopback, _port));
    }

    // --- a client that says what a test wants ---

    private sealed class Login(string name, string keyType, Ed25519PrivateKeyParameters key, byte[] blob, byte[]? tail = null) : PublicKeyAlgorithm(name, keyType, ""), IKeyPair, ISigner
    {
        internal byte[] Application { get; init; } = [];

        internal bool Spoil { get; init; }

        public bool HasPrivateKey => true;

        public string? Comment { get; set; }

        public int DigestLength => 64;

        // The host key of the gateway is of the same kind.
        public override IKeyPair CreateKeyPair() => new SshSignatures.OfferedKey(KeyAlgorithmName);

        public override IKeyPair GenerateKeyPair(int? keySizeInBits = null) => throw new NotSupportedException();

        public override ISigner CreateSigner(IKeyPair keyPair) => this;

        public override IVerifier CreateVerifier(IKeyPair keyPair) => new SshSignatures.Algorithm(Name, KeyAlgorithmName).CreateVerifier(keyPair);

        public void SetPublicKeyBytes(SshBuffer keyBytes) => throw new NotSupportedException();

        public SshBuffer GetPublicKeyBytes(string? algorithmName = null) => SshBuffer.From(blob);

        public void Sign(SshBuffer data, SshBuffer signature)
        {
            byte[] signed = tail is null ? data.ToArray() : [.. SHA256.HashData(Application), .. tail, .. SHA256.HashData(data.ToArray())];
            var made = new byte[DigestLength];
            key.Sign(Org.BouncyCastle.Math.EC.Rfc8032.Ed25519.Algorithm.Ed25519, null, signed, 0, signed.Length, made, 0);
            if (Spoil) made[5] ^= 1;
            made.CopyTo(signature.Array, signature.Offset);
        }

        public override SshBuffer CreateSignatureData(SshBuffer signature)
        {
            var made = base.CreateSignatureData(signature).ToArray();
            return SshBuffer.From([.. made, .. tail ?? []]);
        }

        public void Dispose()
        {
        }
    }

    private static byte[] Field(byte[] value) => [0, 0, (byte)(value.Length >> 8), (byte)value.Length, .. value];

    private static byte[] Field(string value) => Field(Encoding.ASCII.GetBytes(value));

    private static Login Plain(bool spoil = false)
    {
        var key = new Ed25519PrivateKeyParameters(new SecureRandom());
        return new("ssh-ed25519", "ssh-ed25519", key, [.. Field("ssh-ed25519"), .. Field(key.GeneratePublicKey().GetEncoded())]) { Spoil = spoil };
    }

    private static Login InDevice(byte flags)
    {
        const string type = "sk-ssh-ed25519@openssh.com";
        var key = new Ed25519PrivateKeyParameters(new SecureRandom());
        return new(type, type, key, [.. Field(type), .. Field(key.GeneratePublicKey().GetEncoded()), .. Field("ssh:")], [flags, 0, 0, 0, 7]) { Application = "ssh:"u8.ToArray() };
    }

    private sealed class Raw(string type, params byte[][] fields) : ChannelRequestMessage
    {
        protected override void OnWrite(ref SshDataWriter writer)
        {
            RequestType = type;
            base.OnWrite(ref writer);
            foreach (var one in fields) writer.Write(SshBuffer.From(one));
        }
    }

    private static byte[] Number(uint value) => [(byte)(value >> 24), (byte)(value >> 16), (byte)(value >> 8), (byte)value];

    private static Raw Pty(string term, uint columns, uint rows) => new("pty-req", Field(term), Number(columns), Number(rows), Number(0), Number(0), Field("")) { WantReply = true };

    private async Task<(SshClientSession Session, bool IsIn)> ComeAsync(Login login, params Login[] more)
    {
        var spoken = new SshSessionConfiguration(useSecurity: true) { KeepAliveTimeoutInSeconds = 0 };
        spoken.KeyExchangeAlgorithms.Clear();
        spoken.KeyExchangeAlgorithms.Add(SshKeyExchange.P256);
        spoken.EncryptionAlgorithms.Clear();
        spoken.EncryptionAlgorithms.Add(SshCipher.Aes256Gcm);
        spoken.PublicKeyAlgorithms.Clear();
        foreach (var one in more.Prepend(login)) spoken.PublicKeyAlgorithms.Add(one);
        if (login.Name != "ssh-ed25519") spoken.PublicKeyAlgorithms.Add(new SshSignatures.Algorithm("ssh-ed25519", "ssh-ed25519"));
        var session = Open(new SshClientSession(spoken, new System.Diagnostics.TraceSource("test", System.Diagnostics.SourceLevels.Off)));
        session.Authenticating += (_, server) => server.AuthenticationTask = Task.FromResult<ClaimsPrincipal?>(new ClaimsPrincipal());
        var client = Open(new TcpClient());
        await client.ConnectAsync(IPAddress.Loopback, _port);
        await session.ConnectAsync(client.GetStream());
        return (session, await session.AuthenticateClientAsync(new SshClientCredentials("demo", [login, .. more])).WaitAsync(Limit));
    }

    private static async Task<bool> AskAsync(SshChannel channel, ChannelRequestMessage request) => await channel.RequestAsync(request).WaitAsync(Limit);

    [Fact]
    public async Task There_is_a_shell_and_nothing_else()
    {
        Serve();
        var (session, isIn) = await ComeAsync(Plain());
        Assert.True(isIn);
        await Assert.ThrowsAsync<SshChannelException>(() => session.OpenChannelAsync("direct-tcpip").WaitAsync(Limit));
        Assert.False(await session.RequestAsync(new SessionRequestMessage { RequestType = "tcpip-forward", WantReply = true }).WaitAsync(Limit));
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        channel.DataReceived += (_, _) => { }; // without one, the client's library handles nothing more once the shell says something
        foreach (var type in new[] { "exec", "subsystem", "x11-req", "auth-agent-req@openssh.com" }) Assert.False(await AskAsync(channel, new Raw(type, Field("ls")) { WantReply = true }));

        // What cannot be read is refused as well.
        foreach (var type in new[] { "pty-req", "window-change", "env" }) Assert.False(await AskAsync(channel, new Raw(type, [1]) { WantReply = true }));
        Assert.True(await AskAsync(channel, new Raw("shell") { WantReply = true }));
        Assert.False(await AskAsync(channel, new Raw("shell") { WantReply = true }));
    }

    [Fact]
    public async Task The_exit_status_says_how_a_visit_ended()
    {
        Serve();
        var (session, _) = await ComeAsync(Plain());
        Assert.Equal(0u, await ExitAsync(session));
        _desk.Person = _ => (401, "{}");
        Assert.Equal(1u, await ExitAsync(session));
    }

    private static async Task<uint?> ExitAsync(SshClientSession session)
    {
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        channel.DataReceived += (_, data) => channel.AdjustWindow((uint)data.Count);
        var end = new TaskCompletionSource<uint?>();
        channel.Closed += (_, closed) => end.TrySetResult(closed.ExitStatus);
        await AskAsync(channel, new Raw("shell") { WantReply = true });
        return await end.Task.WaitAsync(Limit);
    }

    [Fact]
    public async Task Who_types_no_more_has_left()
    {
        _desk.Terminal = async socket => await Desk.HearAsync(socket);
        Serve();
        var (session, _) = await ComeAsync(Plain());
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        var end = new TaskCompletionSource<uint?>();
        channel.DataReceived += (_, _) => { };
        channel.Closed += (_, closed) => end.TrySetResult(closed.ExitStatus);
        await AskAsync(channel, new Raw("shell") { WantReply = true });
        await channel.SendAsync(SshBuffer.Empty, CancellationToken.None);
        Assert.Equal(0u, await end.Task.WaitAsync(Limit));
    }

    [Fact]
    public async Task Ten_shells_are_enough_for_one_connection_and_one_that_ends_makes_room()
    {
        Serve();
        var (session, _) = await ComeAsync(Plain());
        var shells = new List<SshChannel>();
        for (var at = 0; at < GatewayConnection.MaxShells; at++) shells.Add(await session.OpenChannelAsync().WaitAsync(Limit));
        await Assert.ThrowsAsync<SshChannelException>(() => session.OpenChannelAsync().WaitAsync(Limit));
        await shells[0].CloseAsync();
        for (var more = 0; ; more++)
        {
            try
            {
                await session.OpenChannelAsync().WaitAsync(Limit);
                break;
            }
            catch (SshChannelException) when (more < 100)
            {
                await Task.Delay(20);
            }
        }
    }

    [Theory]
    [InlineData(1, true)]
    [InlineData(0, false)]
    [InlineData(4, false)]
    public async Task A_key_in_a_device_is_good_when_somebody_touched_it(byte flags, bool isGood)
    {
        Serve();
        Assert.Equal(isGood, (await ComeAsync(InDevice(flags))).IsIn);
    }

    [Fact]
    public async Task A_key_that_signs_wrongly_is_not_let_in()
    {
        Serve();
        Assert.False((await ComeAsync(Plain(spoil: true))).IsIn);
        Assert.DoesNotContain(GatewayPass.ActSessions, _desk.Passes.Select(pass => pass.Act));
    }

    [Fact]
    public async Task A_kind_of_key_that_nobody_knows_does_not_stand_in_the_way_of_the_next()
    {
        Serve();
        var strange = Plain();
        var unknown = new Login("ssh-unheard-of", "ssh-unheard-of", new Ed25519PrivateKeyParameters(new SecureRandom()), Field("ssh-unheard-of"));
        Assert.True((await ComeAsync(unknown, strange)).IsIn);
    }

    [Fact]
    public async Task A_key_of_another_kind_than_its_algorithm_ends_the_connection()
    {
        Serve();
        var key = new Ed25519PrivateKeyParameters(new SecureRandom());
        var wrong = new Login("rsa-sha2-256", "ssh-rsa", key, [.. Field("ssh-ed25519"), .. Field(key.GeneratePublicKey().GetEncoded())]);
        await Assert.ThrowsAnyAsync<Exception>(() => ComeAsync(wrong));
        Assert.Empty(_desk.Passes);
    }

    [Fact]
    public async Task Who_types_faster_than_the_server_reads_waits_and_loses_nothing()
    {
        var read = new StringBuilder();
        var go = new TaskCompletionSource();
        const int much = 3 * GatewayShell.MaxTypedBytes;
        _desk.Terminal = async socket =>
        {
            await go.Task;
            while (read.Length < much) read.Append(await Desk.HearAsync(socket));
            await Desk.Close(socket, 1000);
        };
        Serve();
        var (session, _) = await ComeAsync(Plain());
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        var end = new TaskCompletionSource();
        channel.DataReceived += (_, data) => channel.AdjustWindow((uint)data.Count);
        channel.Closed += (_, _) => end.TrySetResult();
        await AskAsync(channel, new Raw("shell") { WantReply = true });
        var typed = string.Concat(Enumerable.Range(0, much / 8).Select(at => $"{at:D7} "));
        var sent = channel.SendAsync(SshBuffer.From(Encoding.ASCII.GetBytes(typed)), CancellationToken.None);
        go.SetResult();
        await sent.WaitAsync(Limit);
        await end.Task.WaitAsync(Limit);
        Assert.Equal(typed, read.ToString());
    }

    /// <summary>Data without regard to what the other end takes.</summary>
    [Microsoft.DevTunnels.Ssh.Services.ServiceActivation(ServiceRequest = "flood")]
    public sealed class Flood(SshSession session) : Microsoft.DevTunnels.Ssh.Services.SshService(session)
    {
        internal Task PourAsync(uint channel, int bytes) => SendMessageAsync(new Drops(channel, bytes), CancellationToken.None);

        private sealed class Drops(uint channel, int bytes) : SshMessage
        {
            public override byte MessageType => 94;

            protected override void OnWrite(ref SshDataWriter writer)
            {
                writer.Write(channel);
                writer.WriteBinary(new SshBuffer(bytes));
            }
        }
    }

    [Theory]
    [InlineData(1, 33 * 1024)]
    [InlineData(4, 32 * 1024)]
    public async Task Who_sends_more_than_is_taken_is_let_go(int times, int bytes)
    {
        Serve();
        var (session, _) = await ComeAsync(Plain());
        session.Config.AddService(typeof(Flood));
        var closed = new TaskCompletionSource();
        session.Closed += (_, _) => closed.TrySetResult();
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        try
        {
            for (var at = 0; at < times; at++) await session.ActivateService<Flood>().PourAsync(channel.RemoteChannelId, bytes);
        }
        catch (Exception end) when (end is ObjectDisposedException or Microsoft.DevTunnels.Ssh.SshConnectionException)
        {
            // It has ended.
        }

        await closed.Task.WaitAsync(Limit);
    }

    [Fact]
    public async Task A_window_is_as_large_as_the_reference_takes_it()
    {
        foreach (var row in Rows("gatewaylogin_golden.json", "terminals", 12))
        {
            var (columns, rows, taken) = (row.GetProperty("columns").GetUInt32(), row.GetProperty("rows").GetUInt32(), row.GetProperty("taken"));
            Assert.Equal(new WindowSize(taken.GetProperty("columns").GetInt32(), taken.GetProperty("rows").GetInt32()), WindowSize.Of(columns, rows));
        }

        // The same over SSH, where the last size before the first picture counts.
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "snapshot", ["screen"] = "here" });
            await Desk.Close(socket, 1000);
        };
        Serve();
        var (session, _) = await ComeAsync(Plain());
        foreach (var row in Rows("gatewaylogin_golden.json", "terminals", 12))
        {
            foreach (var resized in new[] { false, true })
            {
                var channel = await session.OpenChannelAsync().WaitAsync(Limit);
                var (shown, end) = (new StringBuilder(), new TaskCompletionSource());
                channel.DataReceived += (_, data) =>
                {
                    shown.Append(Encoding.UTF8.GetString(data.ToArray()));
                    channel.AdjustWindow((uint)data.Count);
                };
                channel.Closed += (_, _) => end.TrySetResult();
                var (columns, rows) = (row.GetProperty("columns").GetUInt32(), row.GetProperty("rows").GetUInt32());
                Assert.True(await AskAsync(channel, resized ? Pty("xterm", 5, 5) : Pty("xterm", columns, rows)));
                if (resized) Assert.True(await AskAsync(channel, new Raw("window-change", Number(columns), Number(rows), Number(0), Number(0)) { WantReply = true }));
                Assert.True(await AskAsync(channel, new Raw("shell") { WantReply = true }));
                await end.Task.WaitAsync(Limit);
                Assert.Equal(
                    "Signed in as alice (operator)\r\n" + string.Concat(Enumerable.Repeat("\r\n", row.GetProperty("scrolled").GetInt32())) + "\u001b[!p\u001b[2J\u001b[Hhere",
                    shown.ToString());
            }
        }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task What_a_client_sends_of_its_environment_has_an_end(bool inManyShells)
    {
        Serve();
        foreach (var row in Rows("gatewaylogin_golden.json", "environments", 12))
        {
            var (session, _) = await ComeAsync(Plain());
            var closed = new TaskCompletionSource<string>();
            session.Closed += (_, end) => closed.TrySetResult(end.Message);
            var channel = await session.OpenChannelAsync().WaitAsync(Limit);
            var taken = 0;
            try
            {
                foreach (var one in row.GetProperty("variables").EnumerateArray())
                {
                    if (inManyShells && taken % 8 == 7) channel = await session.OpenChannelAsync().WaitAsync(Limit);
                    var sent = new Raw("env", Field(Text(one, "name")!), Field(new byte[one.GetProperty("value_bytes").GetInt32()])) { WantReply = true };
                    if (!await AskAsync(channel, sent)) break;
                    taken++;
                }
            }
            catch (Exception end) when (end is ObjectDisposedException or Microsoft.DevTunnels.Ssh.SshConnectionException)
            {
                // It has ended.
            }

            var name = Text(row, "name");
            Assert.Equal((name, row.GetProperty("taken").GetInt32()), (name, taken));
            if (row.GetProperty("ends").GetBoolean()) Assert.Equal("Too much environment", await closed.Task.WaitAsync(Limit));
            else Assert.True(session.IsConnected, name);
            session.Dispose();
        }
    }

    [Theory]
    [InlineData("xterm-256color", "truecolor", "\u001b[38;2;255;0;0mred")]
    [InlineData("xterm-256color", null, "\u001b[38;5;196mred")]
    [InlineData("dumb", null, "\u001b[31mred")]
    [InlineData("strange", null, "\u001b[38;2;255;0;0mred")]
    public async Task Colours_follow_the_terminal(string term, string? colorTerm, string shown)
    {
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, "\u001b[38;2;255;0;0mred");
            await Desk.Close(socket, 1000);
        };
        Serve();
        var (session, _) = await ComeAsync(Plain());
        var channel = await session.OpenChannelAsync().WaitAsync(Limit);
        var (all, end) = (new StringBuilder(), new TaskCompletionSource());
        channel.DataReceived += (_, data) => all.Append(Encoding.UTF8.GetString(data.ToArray()));
        channel.Closed += (_, _) => end.TrySetResult();
        if (colorTerm is not null) await AskAsync(channel, new Raw("env", Field("COLORTERM"), Field(colorTerm)));
        await AskAsync(channel, Pty(term, 80, 24));
        await AskAsync(channel, new Raw("shell"));
        await end.Task.WaitAsync(Limit);
        Assert.EndsWith(shown, all.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public async Task A_client_that_does_not_answer_any_more_is_let_go()
    {
        Serve(Quick with { KeepAliveS = 1 });
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, _port);
        var spoken = new SshSessionConfiguration(useSecurity: true) { KeepAliveTimeoutInSeconds = 0 };
        spoken.KeyExchangeAlgorithms.Clear();
        spoken.KeyExchangeAlgorithms.Add(SshKeyExchange.P384);
        spoken.EncryptionAlgorithms.Clear();
        spoken.EncryptionAlgorithms.Add(SshCipher.Aes256Gcm);
        spoken.PublicKeyAlgorithms.Clear();
        var login = Plain();
        spoken.PublicKeyAlgorithms.Add(login);
        using var silent = new Silence(client.GetStream());
        using var session = new SshClientSession(spoken, new System.Diagnostics.TraceSource("test", System.Diagnostics.SourceLevels.Off));
        session.Authenticating += (_, server) => server.AuthenticationTask = Task.FromResult<ClaimsPrincipal?>(new ClaimsPrincipal());
        var closed = new TaskCompletionSource();
        session.Closed += (_, _) => closed.TrySetResult();
        await session.ConnectAsync(silent);
        Assert.True(await session.AuthenticateClientAsync(new SshClientCredentials("demo", [login])).WaitAsync(Limit));
        silent.SaysNothing = true;
        await closed.Task.WaitAsync(Limit);
    }

    /// <summary>A connection that can fall silent in one direction.</summary>
    private sealed class Silence(Stream inner) : Stream
    {
        internal volatile bool SaysNothing;

        public override bool CanRead => true;

        public override bool CanSeek => false;

        public override bool CanWrite => true;

        public override long Length => throw new NotSupportedException();

        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }

        public override void Flush()
        {
        }

        public override int Read(byte[] buffer, int offset, int count) => inner.Read(buffer, offset, count);

        public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) => inner.ReadAsync(buffer, offset, count, cancellationToken);

        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default) => inner.ReadAsync(buffer, cancellationToken);

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();

        public override void SetLength(long value) => throw new NotSupportedException();

        public override void Write(byte[] buffer, int offset, int count)
        {
            if (!SaysNothing) inner.Write(buffer, offset, count);
        }

        public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
            SaysNothing ? Task.CompletedTask : inner.WriteAsync(buffer, offset, count, cancellationToken);

        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default) =>
            SaysNothing ? ValueTask.CompletedTask : inner.WriteAsync(buffer, cancellationToken);
    }
}
