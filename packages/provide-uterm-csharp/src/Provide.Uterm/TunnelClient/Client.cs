//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text;
using System.Text.RegularExpressions;

namespace Provide.Uterm.TunnelClient;

/// <summary>
/// Async WebSocket tunnel client. Port of packages/provide-uterm-go/tunnelclient Client.
/// </summary>
public sealed class Client : IAsyncDisposable
{
    private readonly string _wsUrl;
    private readonly string _token;
    private readonly object _gate = new();
    private ClientWebSocket? _conn;
    private readonly SemaphoreSlim _writeLock = new(1, 1);

    /// <summary>The controls, the breaks of lines and paragraphs, and the marks of direction.</summary>
    private const string UnseenPattern = @"[\x00-\x1f\x7f-\x9f\u200e\u200f\u2028-\u202e\u2066-\u2069]";

    public Client(string wsUrl, string token = "")
    {
        _wsUrl = wsUrl;
        _token = token;
    }

    public bool Connected
    {
        get
        {
            lock (_gate)
            {
                return _conn is { State: WebSocketState.Open };
            }
        }
    }

    public async Task ConnectAsync(CancellationToken cancellationToken = default)
    {
        var ws = new ClientWebSocket();
        if (!string.IsNullOrEmpty(_token))
        {
            ws.Options.SetRequestHeader("Authorization", "Bearer " + _token);
        }

        await Transports.WebSocketDial.ConnectAsync(ws, new Uri(_wsUrl), cancellationToken).ConfigureAwait(false);
        lock (_gate)
        {
            _conn = ws;
        }
    }

    public async Task CloseAsync()
    {
        ClientWebSocket? conn;
        lock (_gate)
        {
            conn = _conn;
            _conn = null;
        }

        if (conn is null)
        {
            return;
        }

        try
        {
            if (conn.State == WebSocketState.Open)
            {
                await conn.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None)
                    .ConfigureAwait(false);
            }
        }
        catch
        {
        }
        finally
        {
            conn.Dispose();
        }
    }

    public async Task SendFrameAsync(byte[] frame, CancellationToken cancellationToken = default)
    {
        var conn = Current();
        await _writeLock.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            await conn.SendAsync(frame, WebSocketMessageType.Binary, true, cancellationToken)
                .ConfigureAwait(false);
        }
        finally
        {
            _writeLock.Release();
        }
    }

    public Task SendDataAsync(ReadOnlyMemory<byte> data, CancellationToken cancellationToken = default) =>
        SendFrameAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, data.Span), cancellationToken);

    public Task SendControlAsync(IReadOnlyDictionary<string, object?> msg, CancellationToken cancellationToken = default) =>
        SendFrameAsync(TunnelCodec.EncodeControl(msg), cancellationToken);

    public async Task<TunnelFrame> RecvAsync(CancellationToken cancellationToken = default) =>
        TunnelCodec.DecodeFrame(await RecvMessageAsync(cancellationToken).ConfigureAwait(false));

    /// <summary>The next message as it came, which need not be a frame.</summary>
    internal async Task<byte[]> RecvMessageAsync(CancellationToken cancellationToken = default)
    {
        var conn = Current();
        var buffer = new ArraySegment<byte>(new byte[64 * 1024]);
        using var ms = new MemoryStream();
        WebSocketReceiveResult result;
        do
        {
            result = await conn.ReceiveAsync(buffer, cancellationToken).ConfigureAwait(false);
            if (result.MessageType == WebSocketMessageType.Close)
            {
                throw new InvalidOperationException("tunnelclient: connection closed");
            }

            ms.Write(buffer.Array!, buffer.Offset, result.Count);
        }
        while (!result.EndOfMessage);

        return ms.ToArray();
    }

    /// <summary>
    /// What the server said when it ended the tunnel; often nothing at all. It is shown in a
    /// terminal, so without what one would act on or what would hide the text beside it.
    /// </summary>
    internal string WhyEnded
    {
        get
        {
            lock (_gate) return Regex.Replace(_conn?.CloseStatusDescription ?? "", UnseenPattern, "").Trim();
        }
    }

    /// <summary>Read what comes, for nobody, until the tunnel has ended.</summary>
    internal Task EndedAsync() => PtyShareSession.TypeAsync(() => RecvMessageAsync(), static _ => Task.CompletedTask);

    private ClientWebSocket Current()
    {
        lock (_gate)
        {
            if (_conn is null || _conn.State != WebSocketState.Open)
            {
                throw new InvalidOperationException("tunnelclient: not connected");
            }

            return _conn;
        }
    }

    public async ValueTask DisposeAsync() => await CloseAsync().ConfigureAwait(false);
}

/// <summary>
/// HTTP reverse-proxy intercept helper used by `uterm inspect`.
/// Port of packages/provide-uterm-go/tunnelclient/httpproxy.go (core surface).
/// </summary>
public sealed class HttpInspectProxy : IAsyncDisposable
{
    private readonly string _upstreamBase;
    private HttpListener? _listener;
    private CancellationTokenSource? _cts;
    private Task? _loop;
    public int Port { get; private set; }
    public List<(string Method, string Path, int Status)> Transactions { get; } = new();

    public HttpInspectProxy(string upstreamBase) => _upstreamBase = upstreamBase.TrimEnd('/');

    public Task StartAsync(string host = "127.0.0.1", int port = 0, CancellationToken ct = default)
    {
        var listener = new HttpListener();
        if (port == 0)
        {
            // Bind ephemeral via TcpListener then use that port for HttpListener.
            using var probe = new System.Net.Sockets.TcpListener(System.Net.IPAddress.Loopback, 0);
            probe.Start();
            port = ((System.Net.IPEndPoint)probe.LocalEndpoint).Port;
            probe.Stop();
        }

        listener.Prefixes.Add($"http://{host}:{port}/");
        listener.Start();
        Port = port;
        _listener = listener;
        _cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        _loop = AcceptLoopAsync(_cts.Token);
        return Task.CompletedTask;
    }

    private async Task AcceptLoopAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested && _listener is not null)
        {
            HttpListenerContext ctx;
            try
            {
                ctx = await _listener.GetContextAsync().WaitAsync(ct).ConfigureAwait(false);
            }
            catch
            {
                break;
            }

            _ = Task.Run(async () =>
            {
                try
                {
                    await HandleAsync(ctx, ct).ConfigureAwait(false);
                }
                catch
                {
                    ctx.Response.Abort(); // Abort never throws
                }
            }, ct);
        }
    }

    /// <summary>
    /// The path and query as they were sent, with only what may not stand in a request
    /// line encoded. Decoding would turn <c>%3F</c> into the start of a query.
    /// </summary>
    internal static string RequestPath(string raw) => string.Concat(raw.Select(
        c => c is >= ' ' and <= '~' ? c.ToString() : $"%{(int)c:X2}"));

    /// <summary>The headers of a request that are passed on to the target.</summary>
    internal static IEnumerable<(string Name, string Value)> ForwardedRequestHeaders(
        IEnumerable<(string Name, string Value)> headers) =>
        headers.Where(h => h.Name.ToLowerInvariant() is not ("host" or "transfer-encoding" or "content-length"));

    /// <summary>
    /// The header lines of a response that are passed back, one for one: a repeat stays
    /// separate, because <c>Set-Cookie</c> cannot be joined with commas. The body is
    /// passed back decoded, so a length that counted its encoded form goes with the
    /// <c>Content-Encoding</c> it belonged to.
    /// </summary>
    internal static List<(string Name, string Value)> ForwardedResponseHeaders(
        IReadOnlyCollection<(string Name, string Value)> headers)
    {
        var encoded = headers.Any(h => h.Name.Equals("content-encoding", StringComparison.OrdinalIgnoreCase));
        return headers.Where(h => h.Name.ToLowerInvariant() switch
        {
            "transfer-encoding" or "content-encoding" => false,
            "content-length" => !encoded,
            _ => true,
        }).ToList();
    }

    private async Task HandleAsync(HttpListenerContext ctx, CancellationToken ct)
    {
        var req = ctx.Request;
        // Only a target that starts with a slash can follow the upstream's address:
        // "@elsewhere/" would make the upstream a user name.
        var path = req.RawUrl is ['/', ..] raw ? RequestPath(raw) : req.Url!.PathAndQuery;
        using var client = new HttpClient(new SocketsHttpHandler
        {
            AllowAutoRedirect = false,
            UseCookies = false,
            AutomaticDecompression = DecompressionMethods.All,
        });
        using var upstream = new HttpRequestMessage(
            new HttpMethod(req.HttpMethod),
            new Uri(_upstreamBase + path, new UriCreationOptions { DangerousDisablePathAndQueryCanonicalization = true }));
        if (req.HasEntityBody)
        {
            await using var body = req.InputStream;
            using var ms = new MemoryStream();
            await body.CopyToAsync(ms, ct).ConfigureAwait(false);
            upstream.Content = new ByteArrayContent(ms.ToArray());
        }

        foreach (var (name, value) in ForwardedRequestHeaders(req.Headers.AllKeys.Select(k => (k!, req.Headers[k]!))))
        {
            if (!upstream.Headers.TryAddWithoutValidation(name, value))
            {
                // One that describes a body, which the request need not have.
                (upstream.Content ??= new ByteArrayContent([])).Headers.TryAddWithoutValidation(name, value);
            }
        }

        using var resp = await client.SendAsync(upstream, ct).ConfigureAwait(false);
        ctx.Response.StatusCode = (int)resp.StatusCode;
        var bytes = await resp.Content.ReadAsByteArrayAsync(ct).ConfigureAwait(false);
        lock (Transactions)
        {
            Transactions.Add((req.HttpMethod, path, (int)resp.StatusCode));
        }

        var lines = resp.Headers.NonValidated.Concat(resp.Content.Headers.NonValidated)
            .SelectMany(h => h.Value.Select(value => (h.Key, value))).ToList();
        foreach (var (name, value) in ForwardedResponseHeaders(lines))
        {
            ctx.Response.Headers.Add(name, value);
        }

        // An answer to HEAD states a length and has no body to count.
        ctx.Response.ContentLength64 = resp.Content.Headers.ContentLength ?? bytes.Length;

        await ctx.Response.OutputStream.WriteAsync(bytes, ct).ConfigureAwait(false);
        ctx.Response.Close();
    }

    public async Task StopAsync()
    {
        if (_cts is not null)
        {
            await _cts.CancelAsync().ConfigureAwait(false);
        }

        _listener?.Stop();
        if (_loop is not null)
        {
            // The accept loop turns every accept failure into a break.
            await _loop.ConfigureAwait(false);
        }

        _cts?.Dispose();
        _listener = null;
    }

    public ValueTask DisposeAsync() => new(StopAsync());
}

/// <summary>
/// Local PTY capture share session used by `uterm share`.
/// Captures a child process stdout/stderr and streams tunnel data frames.
/// </summary>
public sealed class PtyShareSession : IAsyncDisposable
{
    private System.Diagnostics.Process? _proc;
    private Task _said = Task.CompletedTask;
    public string Command { get; }
    public bool Running => _proc is { HasExited: false };

    /// <summary>Done once the program that was started has ended.</summary>
    internal Task Ended => _proc!.WaitForExitAsync();

    /// <summary>Done once the tunnel has ended, for which there has to be one.</summary>
    internal Task TunnelEnded { get; private set; } = new TaskCompletionSource().Task;

    public PtyShareSession(string command = "/bin/sh")
    {
        Command = command;
    }

    /// <summary>Start the program: what it writes goes to <paramref name="tunnel"/>, and what is typed there to it.</summary>
    public async Task StartAsync(Client? tunnel = null, CancellationToken ct = default)
    {
        await StartAsync(data => tunnel is { Connected: true } ? tunnel.SendDataAsync(data, ct) : Task.CompletedTask, ct)
            .ConfigureAwait(false);
        if (tunnel is null) return;
        var keyboard = _proc!.StandardInput.BaseStream;
        TunnelEnded = TypeAsync(
            () => tunnel.RecvMessageAsync(ct),
            async typed =>
            {
                try
                {
                    await keyboard.WriteAsync(typed, ct).ConfigureAwait(false);
                    await keyboard.FlushAsync(ct).ConfigureAwait(false);
                }
                catch (Exception error) when (error is IOException or ObjectDisposedException)
                {
                    // The program reads no more. That is no end of the tunnel.
                }
            });
    }

    /// <summary>
    /// Type what comes on the terminal's own channel, until the tunnel ends.
    /// Every message is a frame: its header is not for the program, nor is another channel.
    /// </summary>
    internal static async Task TypeAsync(Func<Task<byte[]>> receive, Func<ReadOnlyMemory<byte>, Task> type)
    {
        try
        {
            while (await receive().ConfigureAwait(false) is { Length: > 0 } message)
            {
                if (message is [TunnelProtocol.ChannelData, _, _, ..]) await type(message.AsMemory(2)).ConfigureAwait(false);
            }
        }
        catch (Exception error) when (error is WebSocketException or IOException or InvalidOperationException or OperationCanceledException)
        {
            // Nobody types any more.
        }
    }

    /// <summary>Start the program; <paramref name="say"/> gets all it writes, one piece at a time.</summary>
    internal Task StartAsync(Func<ReadOnlyMemory<byte>, Task> say, CancellationToken ct = default)
    {
        // Portable launch:
        // - "cmd /c exit 0" / multi-token → FileName + Arguments
        // - absolute/relative path → as-is
        // - bare name on Unix → /usr/bin/env (PATH lookup for true/sh/echo)
        // - bare name on Windows → PATH via ProcessStartInfo.FileName
        string file;
        string args;
        if (Command.Contains(' ', StringComparison.Ordinal))
        {
            var parts = Command.Split(' ', 2, StringSplitOptions.RemoveEmptyEntries);
            file = parts[0];
            args = parts.Length > 1 ? parts[1] : "";
        }
        else if (Path.IsPathRooted(Command)
                 || Command.Contains('/', StringComparison.Ordinal)
                 || Command.Contains('\\', StringComparison.Ordinal))
        {
            file = Command;
            args = "";
        }
        else if (Platform.OsPlatform.IsWindows)
        {
            file = Command;
            args = "";
        }
        else
        {
            file = "/usr/bin/env";
            args = Command;
        }

        var psi = new System.Diagnostics.ProcessStartInfo
        {
            FileName = file,
            Arguments = args,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            RedirectStandardInput = true,
            UseShellExecute = false,
        };
        var proc = System.Diagnostics.Process.Start(psi)
            ?? throw new InvalidOperationException("share: failed to start process");
        _proc = proc;
        var turn = new SemaphoreSlim(1, 1);
        _said = Task.WhenAll(
            PumpAsync(proc.StandardOutput.BaseStream, turn, say, ct), PumpAsync(proc.StandardError.BaseStream, turn, say, ct));
        return Task.CompletedTask;
    }

    /// <summary>
    /// Pass on what comes until nobody can write there any more. That the program has ended
    /// is no reason to stop: what it said last may not have been read yet.
    /// </summary>
    private static async Task PumpAsync(Stream from, SemaphoreSlim turn, Func<ReadOnlyMemory<byte>, Task> say, CancellationToken ct)
    {
        var buf = new byte[4096];
        while (await from.ReadAsync(buf, ct).ConfigureAwait(false) is var n and > 0)
        {
            await turn.WaitAsync(ct).ConfigureAwait(false);
            try
            {
                await say(buf.AsMemory(0, n)).ConfigureAwait(false);
            }
            finally
            {
                turn.Release();
            }
        }
    }

    public async Task WriteAsync(string data, CancellationToken ct = default)
    {
        if (_proc is null || _proc.HasExited)
        {
            throw new InvalidOperationException("share: process not running");
        }

        await _proc.StandardInput.WriteAsync(data.AsMemory(), ct).ConfigureAwait(false);
        await _proc.StandardInput.FlushAsync(ct).ConfigureAwait(false);
    }

    public async ValueTask DisposeAsync()
    {
        if (_proc is null)
        {
            return;
        }

        // What a program that has ended said is still on its way. Something it left behind
        // may hold its output open for as long as it likes, so not for ever.
        if (_proc.HasExited)
        {
            await Task.WhenAny(_said, Task.Delay(TimeSpan.FromSeconds(5))).ConfigureAwait(false);
        }

        // Our own started child: Kill does not throw for it, and is a no-op
        // once it has exited.
        if (!_proc.HasExited)
        {
            _proc.Kill(entireProcessTree: true);
        }

        _proc.Dispose();
        _proc = null;
    }
}
