//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Threading.Channels;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Utilities;
using Org.BouncyCastle.Security;
using Renci.SshNet;
using Renci.SshNet.Common;
using Renci.SshNet.Security;

namespace Provide.Uterm.Transports;

/// <summary>
/// A shell on another host, through SSH.NET. The host has to be who it should be: its key is
/// in one of <see cref="SshOptions.KnownHostsFiles"/>, unless that check is turned off.
/// </summary>
public sealed class SshTransport : IConnectionTransport, IDisposable
{
    /// <summary>What a host may prove itself with. Not <c>ssh-rsa</c> itself, whose signatures are SHA-1.</summary>
    private static readonly string[] HostKeyAlgorithms =
    [
        "ssh-ed25519", "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp384", "ecdsa-sha2-nistp521", "rsa-sha2-512", "rsa-sha2-256",
    ];

    /// <summary>How much of what the host says may wait for a reader before the host has to.</summary>
    internal const int MaxWaitingBytes = 1 << 20;

    /// <summary>How long the host has to say goodbye.</summary>
    private static readonly TimeSpan Goodbye = TimeSpan.FromSeconds(2);

    private SshClient? _client;
    private ShellStream? _shell;

    // ShellStream has no cancellable read (Stream.ReadAsync falls back to a
    // blocking Read that ignores the token), so a dedicated reader drains it
    // into this queue and ReceiveAsync waits on the queue with its timeout.
    private ChannelReader<byte[]>? _inbox;
    private byte[]? _carry;
    private readonly object _lock = new();

    /// <summary>Guards the count of what came and was not received yet.</summary>
    private readonly object _crowd = new();
    private long _waitingBytes;

    // Set by DisconnectAsync so a read or write it interrupts reports our own close.
    private volatile bool _localDisconnect;

    /// <summary>How much came that nobody has received yet.</summary>
    internal long WaitingBytes
    {
        get { lock (_crowd) return _waitingBytes; }
    }

    /// <summary>The address that was reached.</summary>
    internal IPAddress? Peer { get; private set; }

    /// <exception cref="ArgumentException">The options can never work, or a file of host keys cannot be read as one.</exception>
    /// <exception cref="InvalidOperationException">The host is not who it should be.</exception>
    public async Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default)
    {
        options = (options ?? new ConnectOptions()).WithDefaults();
        var ssh = options.Ssh;
        if (string.IsNullOrEmpty(ssh.User))
        {
            throw new ArgumentException("SSH user is required");
        }

        var known = KnownTo(ssh);
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        limit.CancelAfter(options.Timeout);
        try
        {
            var addresses = options.Addresses ?? await Dns.GetHostAddressesAsync(host, limit.Token).ConfigureAwait(false);
            for (var i = 0; ; i++)
            {
                try
                {
                    await ConnectAsync(host, addresses[i], port, options, known, limit.Token).ConfigureAwait(false);
                    return;
                }
                catch (SocketException) when (i < addresses.Count - 1)
                {
                    // Perhaps it is at the next one.
                }
            }
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new TimeoutException($"SSH connection to {host} port {port} timed out");
        }
    }

    /// <summary>The host keys that are trusted, or null when none is asked for.</summary>
    private static KnownHosts? KnownTo(SshOptions ssh)
    {
        if (ssh.InsecureSkipHostKeyVerify) return null;
        if (ssh.KnownHostsFiles.Count == 0)
        {
            throw new InvalidOperationException(
                "SSH host key verification is required; set KnownHostsFiles or InsecureSkipHostKeyVerify");
        }

        var files = ssh.KnownHostsFiles.Where(File.Exists).ToList();
        return files.Count > 0
            ? KnownHosts.Read(files)
            : throw new InvalidOperationException("SSH host key verification is required; no readable known_hosts files found");
    }

    private async Task ConnectAsync(
        string host, IPAddress address, int port, ConnectOptions options, KnownHosts? known, CancellationToken cancellationToken)
    {
        // By its address, so that the name is not looked up again. The host key goes by the name.
        // How long all of it may take is for the caller to say; this is the limit of each step.
        var conn = new ConnectionInfo(address.ToString(), port, options.Ssh.User, Credentials(options.Ssh)) { Timeout = options.Timeout * 2 };
        Order(conn.HostKeyAlgorithms, known?.TypesFor(host, port) ?? new HashSet<string>());
        var client = new SshClient(conn);
        string? distrust = null;
        client.HostKeyReceived += (_, shown) =>
        {
            distrust = known?.Complaint(host, port, shown.HostKey);
            shown.CanTrust = distrust is null;
        };

        ShellStream shell;
        try
        {
            await client.ConnectAsync(cancellationToken).ConfigureAwait(false);
            shell = await Task.Run(
                () => client.CreateShellStream(options.Term, (uint)options.Cols, (uint)options.Rows, 0, 0, 4096), CancellationToken.None)
                .WaitAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (Exception failed)
        {
            _ = Task.Run(client.Dispose, CancellationToken.None);
            if (distrust is null) throw;
            throw new InvalidOperationException($"host key verification failed: {distrust}", failed);
        }

        var inbox = Channel.CreateUnbounded<byte[]>(new UnboundedChannelOptions { SingleReader = true, SingleWriter = true });
        lock (_lock)
        {
            _client = client;
            _shell = shell;
            _inbox = inbox.Reader;
            _carry = null;
            _localDisconnect = false;
            Peer = address;
        }

        shell.DataReceived += (_, said) => HoldBack(said.Data.Length);
        _ = Task.Factory.StartNew(
            () => DrainShell(shell, inbox.Writer), CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);
    }

    /// <summary>Leave the kinds of key that a host may show, those first that can be checked.</summary>
    private static void Order(IDictionary<string, Func<byte[], KeyHostAlgorithm>> algorithms, IReadOnlySet<string> known)
    {
        var usable = HostKeyAlgorithms
            .OrderByDescending(name => known.Contains(name.StartsWith("rsa-", StringComparison.Ordinal) ? "ssh-rsa" : name))
            .Select(name => (name, algorithms[name])).ToList();
        algorithms.Clear();
        foreach (var (name, algorithm) in usable) algorithms.Add(name, algorithm);
    }

    /// <summary>
    /// What to authenticate with: the credentials in <paramref name="ssh"/> and no
    /// others. This may run as a server's own user on behalf of whoever wrote the
    /// options, so that user's key files, agent and Kerberos tickets stay out of it.
    /// </summary>
    internal static AuthenticationMethod[] Credentials(SshOptions ssh)
    {
        var offered = ssh.Keys.Select(key => (AuthenticationMethod)new PrivateKeyAuthenticationMethod(ssh.User, PrivateKey(key))).ToList();
        if (ssh.Password is not null)
        {
            offered.Add(new PasswordAuthenticationMethod(ssh.User, ssh.Password));
            // For hosts that ask rather than take one: the one question it is the answer to, and no other.
            var asked = new KeyboardInteractiveAuthenticationMethod(ssh.User);
            asked.AuthenticationPrompt += (_, asks) =>
            {
                if (asks.Prompts is [{ } only] && only.Request.Contains("password", StringComparison.OrdinalIgnoreCase)) only.Response = ssh.Password;
            };
            offered.Add(asked);
        }

        // The host may let us in as we are.
        return offered.Count > 0 ? [.. offered] : [new NoneAuthenticationMethod(ssh.User)];
    }

    /// <summary>The key in the material itself; it is never the name of a file.</summary>
    internal static PrivateKeyFile PrivateKey(SshKeyAuth key)
    {
        var passphrase = Encoding.UTF8.GetString(key.Passphrase);
        using var written = new MemoryStream(Rewritten(key.PrivateKeyPem, passphrase) ?? key.PrivateKeyPem);
        return passphrase.Length > 0 ? new PrivateKeyFile(written, passphrase) : new PrivateKeyFile(written);
    }

    /// <summary>
    /// An Ed25519 key of a PKCS #8 file as OpenSSH writes it, or null for any other key. The
    /// library takes the header of the key in such a file for its first bytes, and would sign
    /// with another key than the one that was given.
    /// </summary>
    private static byte[]? Rewritten(byte[] pem, string passphrase)
    {
        var text = Encoding.UTF8.GetString(pem);
        if (!PemEncoding.TryFind(text, out var fields)) return null;
        var content = Convert.FromBase64String(text[fields.Base64Data]);
        var key = text[fields.Label] switch
        {
            "PRIVATE KEY" => PrivateKeyFactory.CreateKey(content),
            "ENCRYPTED PRIVATE KEY" => PrivateKeyFactory.DecryptKey(passphrase.ToCharArray(), content),
            _ => null,
        };
        return key is Ed25519PrivateKeyParameters
            ? Encoding.ASCII.GetBytes(PemEncoding.WriteString("OPENSSH PRIVATE KEY", OpenSshPrivateKeyUtilities.EncodePrivateKey(key)))
            : null;
    }

    public async Task DisconnectAsync(CancellationToken cancellationToken = default)
    {
        SshClient? client;
        ShellStream? shell;
        lock (_lock)
        {
            (client, shell) = (_client, _shell);
            _localDisconnect = shell is not null;
            _shell = null;
            _client = null;
            _inbox = null;
            _carry = null;
        }

        if (client is null) return;
        lock (_crowd) Monitor.PulseAll(_crowd);
        // It waits for the host to agree. One that does not is left to do so alone.
        await Task.Run(
            () =>
            {
                // Stop the listener first. During a remote close it disposes the
                // stream under the channel lock, inverting a local stream close.
                try { client.Dispose(); }
                finally { shell!.Dispose(); }
            },
            CancellationToken.None).WaitAsync(Goodbye, cancellationToken).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
    }

    /// <summary>
    /// Count what came, and with too much of it wait for a reader. This holds up the thread
    /// that reads the connection, and by that the host: the library itself keeps all that comes.
    /// </summary>
    private void HoldBack(int length)
    {
        lock (_crowd)
        {
            _waitingBytes += length;
            while (_waitingBytes > MaxWaitingBytes && !_localDisconnect) Monitor.Wait(_crowd);
        }
    }

    /// <summary>A part of what waited was received.</summary>
    private void Received(int length)
    {
        lock (_crowd)
        {
            // Below nothing at times: it may be received before it is counted, and the first of it never is.
            _waitingBytes -= length;
            Monitor.PulseAll(_crowd);
        }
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
            Received(chunk.Length);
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
