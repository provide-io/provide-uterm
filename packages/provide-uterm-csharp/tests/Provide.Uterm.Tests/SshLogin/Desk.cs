//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using System.Net.WebSockets;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading.Channels;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Logging;
using Org.BouncyCastle.Crypto.Parameters;
using Provide.Uterm.Colors;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>A server as a gateway sees it, which answers what a test wants it to.</summary>
internal sealed class Desk : IAsyncDisposable
{
    internal const string OneSession = """{"subject":"alice","role":"operator","sessions":[{"session_id":"demo","display_name":"Demo"}]}""";

    private readonly WebApplication _app;

    private Desk(WebApplication app) => _app = app;

    internal string Url { get; private set; } = "";

    /// <summary>What it answers when it is asked for a key, and for a person.</summary>
    internal Func<GatewayPass, (int Status, string Body)> Key { get; set; } = _ => (200, """{"known":true}""");

    internal Func<GatewayPass, (int Status, string Body)> Person { get; set; } = _ => (200, OneSession);

    /// <summary>What it answers when somebody asks for the keys, with a token and not a pass.</summary>
    internal Func<(int Status, string Body)> Keys { get; set; } = () => (200, "[]");

    /// <summary>What it says before a terminal is opened, if that is not to be.</summary>
    internal Func<int> Refusal { get; set; } = () => 0;

    /// <summary>What it does with an open terminal.</summary>
    internal Func<WebSocket, Task> Terminal { get; set; } = socket => Close(socket, 1000);

    internal Action<HttpResponse> Headers { get; set; } = _ => { };

    internal ConcurrentQueue<GatewayPass> Passes { get; } = new();

    internal int Terminals { get; private set; }

    internal static async Task<Desk> OpenAsync(X509Certificate2? tls = null)
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseKestrelHttpsConfiguration();
        builder.WebHost.ConfigureKestrel(kestrel => kestrel.Listen(IPAddress.Loopback, 0, listen =>
        {
            if (tls is not null) listen.UseHttps(tls);
        }));
        var app = builder.Build();
        app.UseWebSockets();
        var desk = new Desk(app);
        app.Run(desk.AnswerAsync);
        await app.StartAsync();
        desk.Url = app.Urls.Single();
        return desk;
    }

    internal ServerClient Client(ECPrivateKeyParameters? key = null, string? caFile = null) => new(Url, "office", key ?? NewPassKey(), caFile);

    internal static ECPrivateKeyParameters NewPassKey()
    {
        var directory = Directory.CreateTempSubdirectory("uterm-pass-").FullName;
        try
        {
            return GatewayKeys.Create(directory).PassKey;
        }
        finally
        {
            Directory.Delete(directory, recursive: true);
        }
    }

    public async ValueTask DisposeAsync() => await _app.DisposeAsync();

    internal static Task Say(WebSocket socket, string text) =>
        socket.SendAsync(Encoding.UTF8.GetBytes(text), WebSocketMessageType.Text, true, CancellationToken.None);

    internal static Task Say(WebSocket socket, Dictionary<string, object?> frame) => Say(socket, ControlChannelCodec.EncodeControlFrame(frame));

    internal static async Task Close(WebSocket socket, int code, string? reason = null)
    {
        await socket.CloseOutputAsync((WebSocketCloseStatus)code, reason, CancellationToken.None);
        await HearAsync(socket);
    }

    /// <summary>The next message, or null at the end.</summary>
    internal static async Task<string?> HearAsync(WebSocket socket)
    {
        var piece = new byte[64 * 1024];
        try
        {
            var read = await socket.ReceiveAsync(piece, CancellationToken.None);
            return read.MessageType == WebSocketMessageType.Close ? null : Encoding.UTF8.GetString(piece, 0, read.Count);
        }
        catch (WebSocketException)
        {
            return null;
        }
    }

    private async Task AnswerAsync(HttpContext http)
    {
        if (http.Request.Path.StartsWithSegments("/api/ssh-keys", StringComparison.Ordinal))
        {
            var (status, answer) = Keys();
            http.Response.StatusCode = status;
            await http.Response.WriteAsync(answer);
            return;
        }

        var pass = GatewayPass.Read(http.Request.Headers.Authorization.Single()!).Said;
        Passes.Enqueue(pass);
        Headers(http.Response);
        if (http.WebSockets.IsWebSocketRequest)
        {
            Terminals++;
            if (Refusal() is not 0 and var refused)
            {
                http.Response.StatusCode = refused;
                return;
            }

            using var socket = await http.WebSockets.AcceptWebSocketAsync();
            await Terminal(socket);
            return;
        }

        var (code, body) = http.Request.Path == "/api/gateway/key" ? Key(pass) : Person(pass);
        http.Response.StatusCode = code;
        await http.Response.WriteAsync(body);
    }
}

/// <summary>A terminal at which a test types and reads.</summary>
internal sealed class TestTerminal : ITerminal
{
    private readonly Channel<byte[]> _typed = Channel.CreateUnbounded<byte[]>();
    private readonly StringBuilder _shown = new();
    private TaskCompletionSource _news = new(TaskCreationOptions.RunContinuationsAsynchronously);

    public int Rows { get; init; } = 2;

    public ColorMode ColorMode { get; init; } = ColorMode.Passthrough;

    internal string Shown
    {
        get
        {
            lock (_shown) return _shown.ToString();
        }
    }

    internal void Type(string text) => Type(Encoding.UTF8.GetBytes(text));

    internal void Type(byte[] keys) => Assert.True(_typed.Writer.TryWrite(keys));

    internal void HangUp() => _typed.Writer.Complete();

    /// <summary>Wait until this much was shown.</summary>
    internal async Task UntilAsync(string text)
    {
        while (true)
        {
            Task news;
            lock (_shown)
            {
                if (_shown.ToString().Contains(text, StringComparison.Ordinal)) return;
                news = _news.Task;
            }

            await news.WaitAsync(TimeSpan.FromSeconds(20));
        }
    }

    public async Task<byte[]> ReadAsync(CancellationToken cancellationToken) =>
        await _typed.Reader.WaitToReadAsync(cancellationToken) && _typed.Reader.TryRead(out var keys) ? keys : [];

    /// <summary>What everything that is shown waits for.</summary>
    internal Task Shows { get; set; } = Task.CompletedTask;

    public async Task WriteAsync(byte[] data, CancellationToken cancellationToken)
    {
        await Shows.WaitAsync(cancellationToken);
        lock (_shown)
        {
            _shown.Append(Encoding.UTF8.GetString(data));
            _news.SetResult();
            _news = new(TaskCreationOptions.RunContinuationsAsynchronously);
        }
    }
}
