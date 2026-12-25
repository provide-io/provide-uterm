//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Threading.Channels;
using Renci.SshNet;
using Renci.SshNet.Common;

namespace Provide.Uterm.Transports;

/// <summary>
/// SSH shell transport via SSH.NET.
/// Host-key policy: fail closed unless <see cref="SshOptions.InsecureSkipHostKeyVerify"/>
/// is set or a matching OpenSSH known_hosts entry is found.
/// </summary>
public sealed class SshTransport : IConnectionTransport, IDisposable
{
    private SshClient? _client;
    private ShellStream? _shell;

    // ShellStream has no cancellable read (Stream.ReadAsync falls back to a
    // blocking Read that ignores the token), so a dedicated reader drains it
    // into this queue and ReceiveAsync waits on the queue with its timeout.
    private ChannelReader<byte[]>? _inbox;
    private byte[]? _carry;
    private readonly object _lock = new();

    // Set by DisconnectAsync so a read or write it interrupts reports our own close.
    private volatile bool _localDisconnect;

    public Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default)
    {
        options = (options ?? new ConnectOptions()).WithDefaults();
        var ssh = options.Ssh;
        if (string.IsNullOrEmpty(ssh.User))
        {
            throw new ArgumentException("SSH user is required");
        }

        var conn = new ConnectionInfo(host, port, ssh.User, Credentials(ssh));

        if (!ssh.InsecureSkipHostKeyVerify && ssh.KnownHostsFiles.Count == 0)
        {
            throw new InvalidOperationException(
                "SSH host key verification is required; set KnownHostsFiles or InsecureSkipHostKeyVerify");
        }

        if (!ssh.InsecureSkipHostKeyVerify && KnownHosts.ExistingFiles(ssh.KnownHostsFiles).Count == 0)
        {
            throw new InvalidOperationException(
                "SSH host key verification is required; no readable known_hosts files found");
        }

        var client = new SshClient(conn);
        client.HostKeyReceived += (_, e) =>
        {
            if (ssh.InsecureSkipHostKeyVerify)
            {
                e.CanTrust = true;
                return;
            }

            e.CanTrust = KnownHosts.Matches(host, port, e.HostKeyName, e.HostKey, ssh.KnownHostsFiles);
        };

        try
        {
            client.Connect();
        }
        catch (SshConnectionException ex) when (!ssh.InsecureSkipHostKeyVerify)
        {
            client.Dispose();
            throw new InvalidOperationException(
                "SSH host key verification failed (key not trusted by known_hosts)", ex);
        }

        var term = options.Term;
        var shell = client.CreateShellStream(term, (uint)options.Cols, (uint)options.Rows, 0, 0, 4096);
        var inbox = Channel.CreateUnbounded<byte[]>(new UnboundedChannelOptions { SingleReader = true, SingleWriter = true });
        lock (_lock)
        {
            _client = client;
            _shell = shell;
            _inbox = inbox.Reader;
            _carry = null;
            _localDisconnect = false;
        }

        _ = Task.Factory.StartNew(
            () => DrainShell(shell, inbox.Writer), CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);

        return Task.CompletedTask;
    }

    /// <summary>
    /// What to authenticate with: the credentials in <paramref name="ssh"/> and no
    /// others. This may run as a server's own user on behalf of whoever wrote the
    /// options, so that user's key files, agent and Kerberos tickets stay out of it.
    /// </summary>
    internal static AuthenticationMethod[] Credentials(SshOptions ssh)
    {
        var offered = new List<AuthenticationMethod>();
        if (ssh.Key.PrivateKeyPem is { Length: > 0 } pem)
        {
            using var keyStream = new MemoryStream(pem);
            var keyFile = ssh.Key.Passphrase is { Length: > 0 } passphrase
                ? new PrivateKeyFile(keyStream, Encoding.UTF8.GetString(passphrase))
                : new PrivateKeyFile(keyStream);
            offered.Add(new PrivateKeyAuthenticationMethod(ssh.User, keyFile));
        }

        if (!string.IsNullOrEmpty(ssh.Password))
        {
            offered.Add(new PasswordAuthenticationMethod(ssh.User, ssh.Password));
        }

        return offered.Count > 0
            ? offered.ToArray()
            : throw new ArgumentException("SSH password or private key is required");
    }

    public Task DisconnectAsync(CancellationToken cancellationToken = default)
    {
        lock (_lock)
        {
            _localDisconnect = _shell is not null;
            _shell?.Dispose();
            if (_client is { IsConnected: true })
            {
                _client.Disconnect();
            }

            _client?.Dispose();
            _shell = null;
            _client = null;
            _inbox = null;
            _carry = null;
        }

        return Task.CompletedTask;
    }

    /// <summary>
    /// Copies the shell's output into <paramref name="inbox"/> until the channel
    /// ends (completing it) or the read fails (completing it with the failure,
    /// as the transport-closed error a receive reports when the session is gone).
    /// </summary>
    internal void DrainShell(Stream shell, ChannelWriter<byte[]> inbox)
    {
        var buf = new byte[4096];
        try
        {
            int n;
            while ((n = shell.Read(buf, 0, buf.Length)) > 0)
            {
                inbox.TryWrite(buf[..n]);
            }

            inbox.TryComplete();
        }
        catch (Exception ex)
        {
            inbox.TryComplete(IsSessionFailure(ex)
                ? new TransportClosedException("connection lost", CloseFromFailure(ex, _localDisconnect), ex)
                : ex);
        }
    }

    public async Task SendAsync(byte[] data, CancellationToken cancellationToken = default)
    {
        ShellStream shell;
        lock (_lock)
        {
            shell = _shell ?? throw TransportErrors.NotConnected;
        }

        try
        {
            await shell.WriteAsync(data, cancellationToken);
            await shell.FlushAsync(cancellationToken);
        }
        catch (Exception ex) when (IsSessionFailure(ex))
        {
            throw new TransportClosedException("send failed", CloseFromFailure(ex, _localDisconnect), ex);
        }
    }

    /// <summary>
    /// SSH has no Python client counterpart, so it follows the rule proposed in issue
    /// #102: the peer closing the channel or connection is remote (see
    /// <see cref="ReceiveAsync"/>), our own <see cref="DisconnectAsync"/> is local, and
    /// a transport or protocol error is unknown with the error as detail.
    /// </summary>
    internal static TransportClose CloseFromFailure(Exception ex, bool localDisconnect) =>
        localDisconnect
            ? TransportClose.FromException(ex, CloseInitiator.Local)
            : TransportClose.FromException(ex);

    /// <summary>A read or write failure that means the SSH session or channel is gone.</summary>
    internal static bool IsSessionFailure(Exception ex) =>
        ex is SshException or IOException or ObjectDisposedException && ex is not TransportClosedException;

    public async Task<byte[]> ReceiveAsync(int maxBytes, TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        ChannelReader<byte[]> inbox;
        lock (_lock)
        {
            inbox = _inbox ?? throw TransportErrors.NotConnected;
        }

        var max = Math.Max(1, maxBytes);
        byte[] chunk;
        if (Interlocked.Exchange(ref _carry, null) is { } carried)
        {
            chunk = carried;
        }
        else
        {
            using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            cts.CancelAfter(timeout);
            try
            {
                if (!await inbox.WaitToReadAsync(cts.Token).ConfigureAwait(false))
                {
                    // ShellStream reads 0 only once its channel has closed. Before this it
                    // returned an empty chunk, which a reader polling IsConnected() could spin on
                    // while the SSH session outlived the channel.
                    throw new TransportClosedException("connection closed by remote", EndOfStreamClose(_localDisconnect));
                }
            }
            catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
            {
                return Array.Empty<byte>();
            }

            // Single reader: what WaitToReadAsync saw is still there.
            _ = inbox.TryRead(out var next);
            chunk = next!;
        }

        if (chunk.Length > max)
        {
            _carry = chunk[max..];
            return chunk[..max];
        }

        return chunk;
    }

    /// <summary>The close a channel end-of-stream reports: ours after DisconnectAsync, else the peer's.</summary>
    internal static TransportClose EndOfStreamClose(bool localDisconnect) =>
        new(localDisconnect ? CloseInitiator.Local : CloseInitiator.Remote);

    public bool IsConnected()
    {
        lock (_lock)
        {
            return _client is { IsConnected: true };
        }
    }

    public void Dispose() => DisconnectAsync().GetAwaiter().GetResult();
}
