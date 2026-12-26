//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Security.Claims;
using System.Text;
using Microsoft.DevTunnels.Ssh;
using Microsoft.DevTunnels.Ssh.Algorithms;
using Microsoft.DevTunnels.Ssh.Events;
using Microsoft.DevTunnels.Ssh.IO;
using Microsoft.DevTunnels.Ssh.Messages;
using Microsoft.DevTunnels.Ssh.Services;
using Provide.Uterm.Audit;

namespace Provide.Uterm.SshLogin;

/// <summary>How long a gateway waits for what.</summary>
internal sealed record GatewayTimes(TimeSpan Login, int KeepAliveS, Patience Patience)
{
    internal static readonly GatewayTimes Usual = new(TimeSpan.FromSeconds(30), 30, Patience.Usual);
}

/// <summary>
/// Serves SSH in front of a server: public keys alone, and a shell alone. It decides nothing.
/// The server says which keys are known, whom they stand for and what those may open. Port of
/// <c>gateway/ssh_server.py</c>; what a visitor then sees is <see cref="SshVisit"/>.
/// </summary>
internal sealed class SshGateway(ServerClient server, GatewayKeys keys, GatewayTimes? times = null)
{
    internal static readonly Provide.Telemetry.Logger Log = Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.gateway");

    private static readonly TimeSpan AcceptAgain = TimeSpan.FromSeconds(1);

    private readonly Doorway _doorway = new();

    internal ServerClient Server => server;

    internal GatewayKeys Keys => keys;

    internal GatewayTimes Times { get; } = times ?? GatewayTimes.Usual;

    /// <summary>Lets people in at <paramref name="listener"/> until it is cancelled, and ends when all have gone.</summary>
    internal async Task ServeAsync(TcpListener listener, CancellationToken cancellationToken)
    {
        try
        {
            await ServeAsync(listener.AcceptTcpClientAsync, cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            listener.Stop();
        }
    }

    /// <summary>The same for whoever <paramref name="accept"/> lets in.</summary>
    internal async Task ServeAsync(Func<CancellationToken, ValueTask<TcpClient>> accept, CancellationToken cancellationToken)
    {
        var visitors = new HashSet<Task>();
        try
        {
            while (true)
            {
                TcpClient client;
                try
                {
                    client = await accept(cancellationToken).ConfigureAwait(false);
                }
                catch (SocketException busy)
                {
                    // Too many open files, say, which passes.
                    ServerClient.Warn("gateway_accept_failed", "error", busy.SocketErrorCode.ToString());
                    await Task.Delay(AcceptAgain, cancellationToken).ConfigureAwait(false);
                    continue;
                }

                visitors.RemoveWhere(one => one.IsCompleted);
                visitors.Add(Task.Run(() => ReceiveAsync(client, cancellationToken), CancellationToken.None));
            }
        }
        catch (OperationCanceledException)
        {
            // It is told to stop.
        }

        // Whoever is there goes with it.
        await Task.WhenAll(visitors).ConfigureAwait(false);
    }

    private async Task ReceiveAsync(TcpClient client, CancellationToken cancellationToken)
    {
        using (client)
        {
            string address;
            try
            {
                client.NoDelay = true;
                address = Doorway.AddressOf((client.Client.RemoteEndPoint as IPEndPoint ?? throw new SocketException((int)SocketError.NotConnected)).Address);
            }
            catch (SocketException)
            {
                // Gone before anybody looked.
                return;
            }

            if (!_doorway.Come(address))
            {
                ServerClient.Warn("gateway_too_many_connections", "address", address);
                return;
            }

            var connection = new GatewayConnection(this, client, address, () => _doorway.LoggedIn(address));
            try
            {
                await connection.RunAsync(cancellationToken).ConfigureAwait(false);
            }
            finally
            {
                _doorway.Leave(address, waiting: !connection.IsLoggedIn);
            }
        }
    }
}

/// <summary>One SSH connection.</summary>
internal sealed class GatewayConnection
{
    internal const int MaxKeysTried = 6;
    internal const int MaxShells = 10;

    /// <summary>How many times a client may leave the question open whether it is still there.</summary>
    private const int MaxSilences = 3;

    private static readonly TraceSource NoTrace = new("uterm-gateway", SourceLevels.Off);

    // Who it is, the server says at every step; here it is enough that somebody is.
    private static readonly ClaimsPrincipal Somebody = new(new ClaimsIdentity("publickey"));

    private readonly SshGateway _gateway;
    private readonly TcpClient _client;
    private readonly string _address;
    private readonly Action _loggedIn;
    private readonly SshServerSession _session;
    private readonly TaskCompletionSource _closed = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly CancellationTokenSource _ended = new();
    private readonly Dictionary<string, bool> _known = [];
    private readonly Allowance _allowance = new();
    private readonly List<GatewayShell> _shells = [];

    private string _userName = "";

    // The key whose signature was good. A key that is only offered says nothing about who is
    // there: anybody can offer any public key.
    private volatile string? _fingerprint;

    internal GatewayConnection(SshGateway gateway, TcpClient client, string address, Action loggedIn)
    {
        (_gateway, _client, _address, _loggedIn) = (gateway, client, address, loggedIn);
        _session = new SshServerSession(Configuration(gateway.Times.KeepAliveS), NoTrace)
        {
            Credentials = new SshServerCredentials(new SshSignatures.HostKey(gateway.Keys)),
        };
        _session.Authenticating += (_, offered) => offered.AuthenticationTask = AuthenticateAsync(offered);
        _session.ChannelOpening += (_, opening) => Open(opening);
        _session.KeepAliveFailed += (_, silence) =>
        {
            if (silence.Count >= MaxSilences) _client.Close();
        };
        _session.Closed += (_, _) => _closed.TrySetResult();
    }

    internal bool IsLoggedIn => _fingerprint is not null;

    /// <summary>From its first byte to its last.</summary>
    internal async Task RunAsync(CancellationToken cancellationToken)
    {
        await using var stopped = cancellationToken.Register(_client.Close);
        await using var late = new Timer(_ => CloseUnlessLoggedIn(), null, _gateway.Times.Login, Timeout.InfiniteTimeSpan);
        try
        {
            await _session.ConnectAsync(_client.GetStream(), CancellationToken.None).ConfigureAwait(false);
            await _closed.Task.ConfigureAwait(false);
        }
        catch (Exception end)
        {
            // It spoke no SSH, or none that is spoken here, or is gone.
            SshGateway.Log.Debug("gateway_no_session", new Dictionary<string, object?> { ["error"] = end.GetType().Name });
        }
        finally
        {
            await _ended.CancelAsync().ConfigureAwait(false);
            _client.Close();
            // It discards itself when it is closed, and does not bear both at once.
            await Task.Run(_session.Dispose, CancellationToken.None).ContinueWith(done => done.Exception, TaskScheduler.Default).ConfigureAwait(false);
            GatewayShell[] shells;
            lock (_shells) shells = [.. _shells];
            await Task.WhenAll(shells.Select(shell => shell.Visit)).ConfigureAwait(false);
            _ended.Dispose();
        }
    }

    /// <summary>What this end speaks: nothing that is weak, nothing compressed, and nothing beside a shell.</summary>
    private static SshSessionConfiguration Configuration(int keepAliveS)
    {
        var spoken = new SshSessionConfiguration(useSecurity: true)
        {
            KeepAliveTimeoutInSeconds = keepAliveS,
            // Beside the keys that are counted here: whoever signs wrongly over and over.
            MaxClientAuthenticationAttempts = MaxKeysTried + 1,
        };
        Only(spoken.KeyExchangeAlgorithms, SshKeyExchange.P384, SshKeyExchange.P256);
        // Alone, since it counts its packets itself: the library has no strict exchange of keys, which the others need.
        Only(spoken.EncryptionAlgorithms, SshCipher.Aes256Gcm);
        // Not used with that cipher, but some clients want to agree on one.
        Only(spoken.HmacAlgorithms, SshAlgorithms.Hmac.HmacSha512Etm, SshAlgorithms.Hmac.HmacSha256Etm, SshAlgorithms.Hmac.HmacSha512, SshAlgorithms.Hmac.HmacSha256);
        // One packet of a compressed stream can be a thousand times as long as it came.
        Only(spoken.CompressionAlgorithms, SshAlgorithms.Compression.None);
        Only(spoken.PublicKeyAlgorithms, [.. SshSignatures.Taken.Select(one => new SshSignatures.Algorithm(one.Name, one.KeyType))]);
        Only(spoken.AuthenticationMethods, AuthenticationMethods.PublicKey);
        Only(spoken.ProtocolExtensions, SshProtocolExtensionNames.ServerSignatureAlgorithms);
        spoken.Messages[AuthenticationRequestMessage.MessageNumber] = typeof(LoginRequest);
        spoken.AddService(typeof(Announcer));
        return spoken;
    }

    private static void Only<T>(ICollection<T> list, params T[] these)
    {
        list.Clear();
        foreach (var one in these) list.Add(one);
    }

    private void CloseUnlessLoggedIn()
    {
        if (IsLoggedIn) return;
        SshGateway.Log.Info("gateway_not_logged_in", new Dictionary<string, object?> { ["address"] = _address });
        _client.Close();
    }

    /// <summary>Whether the key may log in; asked when it is offered and when it has signed.</summary>
    private async Task<ClaimsPrincipal?> AuthenticateAsync(SshAuthenticatingEventArgs offered)
    {
        if (IsLoggedIn || offered.PublicKey is not SshSignatures.OfferedKey key) return null;
        var fingerprint = SshPublicKey.FingerprintOf(key.Blob);
        if (!_known.TryGetValue(fingerprint, out var known))
        {
            if (_known.Count >= MaxKeysTried)
            {
                await Announcer.EndAsync(_session, SshDisconnectReason.NoMoreAuthMethodsAvailable, "Too many authentication failures").ConfigureAwait(false);
                return null;
            }

            var refused = await WhyRefusedAsync(key.Blob, fingerprint).ConfigureAwait(false);
            if (refused is not null) await Announcer.ShowAsync(_session, refused + "\r\n").ConfigureAwait(false);
            _known[fingerprint] = known = refused is null;
        }

        if (!known) return null;
        if (offered.AuthenticationType == SshAuthenticationType.ClientPublicKey)
        {
            _userName = offered.Username ?? "";
            _fingerprint = fingerprint;
            _loggedIn();
            SshGateway.Log.Info(
                "gateway_logged_in",
                new Dictionary<string, object?> { ["fingerprint"] = AuditTrail.LegibleFingerprints(fingerprint), ["address"] = _address });
        }

        return Somebody;
    }

    /// <summary>What the person has to know about a key that may not log in, or null for one that may.</summary>
    private async Task<string?> WhyRefusedAsync(byte[] blob, string fingerprint)
    {
        try
        {
            SshPublicKey.FromBlob(blob);
        }
        catch (SshKeyTextException unusable)
        {
            return $"The key {fingerprint} cannot be used here: {unusable.Message}";
        }

        try
        {
            return await _gateway.Server.IsKnownAsync(new(fingerprint, _address), _ended.Token).ConfigureAwait(false)
                ? null
                : $"The key {fingerprint} is not known here, or its holder has not signed in for a while.\r\nSign in and look at {_gateway.Server.KeysPage}";
        }
        catch (NoSshLoginException)
        {
            return SshVisit.NoSshLogin;
        }
        catch (NoAnswerException)
        {
            return SshVisit.CannotAsk;
        }
    }

    private void Open(SshChannelOpeningEventArgs opening)
    {
        if (opening.Channel.ChannelType != "session")
        {
            (opening.FailureReason, opening.FailureDescription) = (SshChannelOpenFailureReason.AdministrativelyProhibited, "there is a shell here and nothing else");
            return;
        }

        lock (_shells)
        {
            _shells.RemoveAll(shell => shell.IsOver);
            if (_shells.Count >= MaxShells)
            {
                (opening.FailureReason, opening.FailureDescription) = (SshChannelOpenFailureReason.ResourceShortage, "too many shells");
                return;
            }

            opening.Channel.MaxWindowSize = GatewayShell.MaxTypedBytes;
            // The library still counts down from its own size, and would let a client wait for ever.
            opening.Channel.AdjustWindow(SshChannel.DefaultMaxWindowSize - GatewayShell.MaxTypedBytes);
            _shells.Add(new GatewayShell(opening.Channel, _allowance, RunVisitAsync, _client.Close, _ended.Token));
        }
    }

    private Task<int> RunVisitAsync(ITerminal terminal, CancellationToken cancellationToken) =>
        new SshVisit(terminal, _gateway.Server, new(_fingerprint!, _address), _gateway.Times.Patience).RunAsync(_userName, cancellationToken);

    /// <summary>
    /// A request to log in. The library ends a connection that offers a key of a kind it does
    /// not know, though the client may have others; such a request is for a method that is not
    /// there, which is refused and no more.
    /// </summary>
    [SshMessage("SSH_MSG_USERAUTH_REQUEST", MessageNumber)]
    internal sealed class LoginRequest : AuthenticationRequestMessage
    {
        private const string Unknown = "unknown";

        protected override void OnRead(ref SshDataReader reader)
        {
            base.OnRead(ref reader);
            if (MethodName != AuthenticationMethods.PublicKey) return;
            reader.ReadBoolean();
            var algorithm = reader.ReadString(Encoding.ASCII);
            if (SshSignatures.Taken.All(one => one.Name != algorithm)) Refuse();
        }

        private void Refuse()
        {
            // Its method can only be read, so another request is read in its place.
            var writer = new SshDataWriter();
            writer.Write(Username ?? "", Encoding.UTF8);
            writer.Write(ServiceName ?? "", Encoding.ASCII);
            writer.Write(Unknown, Encoding.ASCII);
            var other = new SshDataReader(writer.ToBuffer());
            base.OnRead(ref other);
        }
    }

    /// <summary>Says to a client what the library cannot say, or not as other clients read it.</summary>
    [ServiceActivation(ServiceRequest = "announcer@uterm")]
    internal sealed class Announcer(SshSession session) : SshService(session)
    {
        /// <summary>Text for the person who logs in.</summary>
        internal static Task ShowAsync(SshSession session, string text) =>
            session.ActivateService<Announcer>().SendMessageAsync(new Said(Said.Banner, text), CancellationToken.None);

        /// <summary>Ends the connection and says why, in a whole message: the library leaves out the language, and some clients read none of it then.</summary>
        internal static async Task EndAsync(SshSession session, SshDisconnectReason reason, string text)
        {
            await session.ActivateService<Announcer>().SendMessageAsync(new Said(Said.Disconnect, text, reason), CancellationToken.None).ConfigureAwait(false);
            await session.CloseAsync(SshDisconnectReason.ConnectionLost, text).ConfigureAwait(false);
        }
    }

    /// <summary>A text, in no language in particular.</summary>
    private sealed class Said(byte number, string text, SshDisconnectReason? reason = null) : SshMessage
    {
        internal const byte Disconnect = 1;
        internal const byte Banner = 53;

        public override byte MessageType => number;

        protected override void OnWrite(ref SshDataWriter writer)
        {
            if (reason is { } why) writer.Write((uint)why);
            writer.Write(text, Encoding.UTF8);
            writer.Write("", Encoding.ASCII);
        }
    }
}
