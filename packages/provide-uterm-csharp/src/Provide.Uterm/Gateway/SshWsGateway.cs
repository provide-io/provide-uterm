//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using System.Text;
using FxSsh;
using FxSsh.Services;
using Provide.Uterm.Auth;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Gateway;

/// <summary>
/// SSH server that bridges each inbound shell session to a remote terminal WebSocket.
/// Uses FxSsh for the SSH wire protocol; I/O is pumped via <see cref="GatewayDrive"/>.
/// Port of packages/provide-uterm-go/gateway/ssh.go (session → WS path).
/// </summary>
public sealed class SshWsGateway : IAsyncDisposable
{
    private readonly string _wsUrl;
    private readonly bool _allowUnauthenticated;
    private readonly ISshKeyResolver? _keyResolver;
    private readonly bool _requireResolver;
    private readonly byte[]? _upstreamProxySecret;
    private SshServer? _server;
    private readonly ConcurrentDictionary<FxSsh.Session, byte> _sessions = new();

    /// <param name="wsUrl">Upstream terminal WebSocket URL.</param>
    /// <param name="allowUnauthenticated">
    /// Allow a non-loopback bind without required key authentication.
    /// </param>
    /// <param name="keyResolver">
    /// Asked who owns each key a client offers. The identity of the key a session
    /// authenticated with is the first message on its WebSocket.
    /// </param>
    /// <param name="requireResolver">
    /// Refuse keys the resolver does not know, and passwords. When false both are
    /// accepted, without an identity.
    /// </param>
    /// <param name="upstreamProxySecret">Signs the identity frame.</param>
    public SshWsGateway(
        string wsUrl,
        bool allowUnauthenticated = false,
        ISshKeyResolver? keyResolver = null,
        bool requireResolver = false,
        byte[]? upstreamProxySecret = null)
    {
        if (requireResolver && keyResolver is null)
        {
            throw new ArgumentException("a required key resolver must be given", nameof(keyResolver));
        }

        _wsUrl = wsUrl;
        _allowUnauthenticated = allowUnauthenticated;
        _keyResolver = keyResolver;
        _requireResolver = requireResolver;
        _upstreamProxySecret = upstreamProxySecret;
    }

    public int Port { get; private set; }

    /// <summary>Sessions currently connected (a session leaves once FxSsh reports it disconnected).</summary>
    internal int SessionCount => _sessions.Count;

    /// <summary>
    /// Pumps one SSH channel (as a duplex stream) against the WebSocket URL until
    /// either side ends. A seam over <see cref="GatewayDrive.RunSshAsync"/>.
    /// </summary>
    internal Func<Stream, string, IReadOnlyDictionary<string, object?>?, CancellationToken, Task> Drive { get; set; } =
        GatewayDrive.RunSshAsync;

    public void Start(string host = "127.0.0.1", int port = 0)
    {
        GatewayBindPolicy.RequireUnauthenticatedAllowed(host, _allowUnauthenticated || _requireResolver);

        var ip = host is "0.0.0.0" or "" ? IPAddress.Any : IPAddress.Parse(host);
        // Ephemeral: FxSsh needs a concrete bind port, so port 0 (or less)
        // probes a free one first.
        if (port <= 0)
        {
            var probe = new TcpListener(ip, 0);
            probe.Start();
            port = ((IPEndPoint)probe.LocalEndpoint).Port;
            probe.Stop();
        }

        var info = new StartingInfo(ip, port, "SSH-2.0-provide-uterm");
        var server = new SshServer(info);
        // Ephemeral host keys (generated each process).
        var rsa = KeyGenerator.GenerateRsaKeyPem(2048);
        server.AddHostKey("rsa-sha2-256", rsa);
        server.AddHostKey("rsa-sha2-512", rsa);
        server.AddHostKey("ecdsa-sha2-nistp256", KeyGenerator.GenerateECDsaKeyPem("nistp256"));

        server.ConnectionAccepted += OnConnectionAccepted;
        server.Start();
        _server = server;
        Port = port;
    }

    private void OnConnectionAccepted(object? sender, FxSsh.Session session)
    {
        _sessions[session] = 0;
        session.Disconnected += (_, _) => _sessions.TryRemove(session, out _);
        var auth = new SessionAuth(this);
        session.ServiceRegistered += (_, service) => OnServiceRegistered(session, auth, service);
    }

    private void OnServiceRegistered(FxSsh.Session session, SessionAuth auth, SshService service)
    {
        if (service is UserAuthService userAuth)
        {
            userAuth.UserAuth += (_, e) => e.Result = auth.Offer(e);
            userAuth.Succeed += (_, _) => auth.Succeed();
        }
        else if (service is ConnectionService conn)
        {
            conn.CommandOpened += (_, e) => OnCommandOpened(session, auth.Identity, e);
        }
    }

    /// <summary>
    /// Decides one connection's authentication requests and keeps the identity it
    /// authenticated as. A key is offered before its signature is checked, or
    /// with none at all, so the identity counts only once FxSsh reports success.
    /// </summary>
    internal sealed class SessionAuth(SshWsGateway gateway)
    {
        private ResolvedIdentity? _offered;

        public ResolvedIdentity? Identity { get; private set; }

        public void Succeed() => Identity = _offered;

        public bool Offer(UserAuthArgs e)
        {
            _offered = null;
            if (e.Key is null)
            {
                return !gateway._requireResolver; // a password
            }

            if (gateway._keyResolver is null)
            {
                return true;
            }

            var fingerprint = SshAuth.FingerprintFromWireKey(e.Key);
            var resolved = gateway._keyResolver.ResolveAsync(fingerprint, e.Key, e.Username).GetAwaiter().GetResult();
            if (resolved is null)
            {
                return !gateway._requireResolver;
            }

            // The resolver says who and with what claims; which key was presented
            // is the gateway's to say, or a resolver could make audit logs lie.
            _offered = new ResolvedIdentity
            {
                Subject = resolved.Subject,
                Claims = resolved.Claims,
                Fingerprint = fingerprint,
            };
            return true;
        }
    }

    private Dictionary<string, object?>? IdentityFrame(ResolvedIdentity? identity) =>
        identity is null
            ? null
            : Builders.MakeIdentity(
                identity.Subject,
                identity.Claims,
                includeClaims: true,
                identity.Fingerprint,
                transport: "ssh",
                _upstreamProxySecret);

    private void OnCommandOpened(FxSsh.Session session, ResolvedIdentity? identity, CommandRequestedArgs e)
    {
        if (!string.Equals(e.ShellType, "shell", StringComparison.OrdinalIgnoreCase) &&
            !string.Equals(e.ShellType, "exec", StringComparison.OrdinalIgnoreCase))
        {
            return;
        }

        // FxSsh answers the request with failure unless the handler agrees;
        // without this no client ever got a shell.
        e.Agreed = true;

        // Bridge SSH channel ↔ remote WS (same control-channel path as telnet).
        var channel = e.Channel;
        var pumpCts = new CancellationTokenSource();
        // A session that goes away without closing its channel (client drop,
        // gateway stop) ends the pump too, rather than leaving it to the far side.
        session.Disconnected += (_, _) => pumpCts.Cancel();
        var local = new ChannelStream(channel, pumpCts);

        _ = Task.Run(async () =>
        {
            try
            {
                await Drive(local, _wsUrl, IdentityFrame(identity), pumpCts.Token).ConfigureAwait(false);
            }
            catch
            {
                // peer closed
            }
            finally
            {
                try
                {
                    channel.SendClose();
                }
                catch
                {
                }

                await local.DisposeAsync().ConfigureAwait(false);
            }
        });
    }

    public Task StopAsync()
    {
        // Stop disconnects live sessions; FxSsh throws from it only for a server
        // that was never started, and _server is set only once Start succeeded.
        _server?.Stop();
        _server?.Dispose();
        _server = null;
        return Task.CompletedTask;
    }

    public async ValueTask DisposeAsync() => await StopAsync().ConfigureAwait(false);

    /// <summary>Stream adapter over an FxSsh session channel.</summary>
    private sealed class ChannelStream : Stream
    {
        private readonly Channel _channel;
        private readonly CancellationTokenSource _cts;
        private readonly ConcurrentQueue<byte[]> _inbox = new();
        private readonly SemaphoreSlim _data = new(0);
        private byte[]? _remnant;
        private int _remnantOffset;
        private bool _closed;

        public ChannelStream(Channel channel, CancellationTokenSource cts)
        {
            _channel = channel;
            _cts = cts;
            channel.DataReceived += (_, data) =>
            {
                if (data.Length > 0)
                {
                    // ToArray, not a cast: FxSsh 1.4.0 hands the callback a
                    // ReadOnlyMemory<byte> over ITS buffer, which it is free to
                    // reuse once the handler returns. The queue outlives the
                    // callback, so anything enqueued has to be our own copy —
                    // this is a correctness requirement, not a type workaround.
                    _inbox.Enqueue(data.ToArray());
                    _data.Release(); // unbounded, never disposed: cannot throw
                }
            };
            channel.CloseReceived += (_, _) =>
            {
                _closed = true;
                _data.Release();
                _cts.Cancel();
            };
            channel.EofReceived += (_, _) =>
            {
                _closed = true;
                _data.Release();
            };
        }

        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();
        public override long Position
        {
            get => throw new NotSupportedException();
            set => throw new NotSupportedException();
        }

        public override void Flush()
        {
        }

        public override int Read(byte[] buffer, int offset, int count) =>
            ReadAsync(buffer.AsMemory(offset, count), CancellationToken.None).AsTask().GetAwaiter().GetResult();

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            while (true)
            {
                if (_remnant is not null)
                {
                    var n = Math.Min(buffer.Length, _remnant.Length - _remnantOffset);
                    _remnant.AsSpan(_remnantOffset, n).CopyTo(buffer.Span);
                    _remnantOffset += n;
                    if (_remnantOffset >= _remnant.Length)
                    {
                        _remnant = null;
                        _remnantOffset = 0;
                    }

                    return n;
                }

                if (_inbox.TryDequeue(out var chunk))
                {
                    var n = Math.Min(buffer.Length, chunk.Length);
                    chunk.AsSpan(0, n).CopyTo(buffer.Span);
                    if (n < chunk.Length)
                    {
                        _remnant = chunk;
                        _remnantOffset = n;
                    }

                    return n;
                }

                if (_closed)
                {
                    return 0;
                }

                using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, _cts.Token);
                try
                {
                    await _data.WaitAsync(linked.Token).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    return 0;
                }
            }
        }

        public override void Write(byte[] buffer, int offset, int count) =>
            WriteAsync(buffer.AsMemory(offset, count), CancellationToken.None).AsTask().GetAwaiter().GetResult();

        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (buffer.Length == 0)
            {
                return ValueTask.CompletedTask;
            }

            try
            {
                _channel.SendData(buffer.ToArray());
            }
            catch
            {
                _closed = true;
            }

            return ValueTask.CompletedTask;
        }

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();

        protected override void Dispose(bool disposing)
        {
            _closed = true;
            _cts.Cancel(); // the pump's source, never disposed
            base.Dispose(disposing);
        }

        public override async ValueTask DisposeAsync()
        {
            Dispose(true);
            await ValueTask.CompletedTask;
        }
    }
}
