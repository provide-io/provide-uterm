//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.Cli;

/// <summary>A server that makes tunnels, as far as the commands that open one see it.</summary>
internal sealed class TunnelDesk : IAsyncDisposable
{
    private readonly WebApplication _app;
    private readonly TaskCompletionSource<Far> _opened = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly TaskCompletionSource _closing = new(TaskCreationOptions.RunContinuationsAsynchronously);

    private TunnelDesk(WebApplication app) => _app = app;

    internal string Url { get; private set; } = "";

    /// <summary>The fields of its answer to whoever wants a tunnel.</summary>
    internal Dictionary<string, object?> Tunnel { get; } = new()
    {
        ["tunnel_id"] = "t-1",
        ["share_url"] = "https://uterm.example/s/t-1",
        ["control_url"] = "https://uterm.example/c/t-1",
        ["ws_endpoint"] = "/tunnel/t-1",
        ["worker_token"] = "worker-token",
    };

    /// <summary>What it says instead, if it makes none.</summary>
    internal (int Status, string Body)? Refusal { get; set; }

    /// <summary>What it says instead of opening a socket.</summary>
    internal (int Status, string Body)? SocketRefusal { get; set; }

    /// <summary>How much longer that is announced to be than it is.</summary>
    internal int Withheld { get; set; }

    /// <summary>Whether it takes in what comes through a tunnel.</summary>
    internal bool Reads { get; set; } = true;

    internal ConcurrentQueue<(JsonElement Body, string Token, string Agent)> Asked { get; } = new();

    internal ConcurrentQueue<(string Path, string Token)> Sockets { get; } = new();

    /// <summary>The other end of the first socket that is opened.</summary>
    internal Task<Far> Opened => _opened.Task.WaitAsync(RunningCommand.Soon);

    internal static async Task<TunnelDesk> OpenAsync()
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.ConfigureKestrel(kestrel => kestrel.Listen(IPAddress.Loopback, 0));
        var app = builder.Build();
        app.UseWebSockets();
        var desk = new TunnelDesk(app);
        app.Run(desk.AnswerAsync);
        await app.StartAsync();
        desk.Url = app.Urls.Single();
        return desk;
    }

    private async Task AnswerAsync(HttpContext context)
    {
        var token = context.Request.Headers.Authorization.ToString();
        if (context.WebSockets.IsWebSocketRequest)
        {
            Sockets.Enqueue((context.Request.Path, token));
            if (SocketRefusal is { } no)
            {
                context.Response.StatusCode = no.Status;
                if (Withheld > 0) context.Response.ContentLength = Encoding.UTF8.GetByteCount(no.Body) + Withheld;
                await context.Response.WriteAsync(no.Body);
                return;
            }

            using var socket = await context.WebSockets.AcceptWebSocketAsync();
            var far = new Far(socket, context);
            _opened.TrySetResult(far);
            await (Reads ? Task.WhenAny(far.ReadAsync(), _closing.Task) : _closing.Task);
            return;
        }

        Assert.Equal(("POST", "/api/tunnels"), (context.Request.Method, context.Request.Path.ToString()));
        using var body = await JsonDocument.ParseAsync(context.Request.Body);
        Asked.Enqueue((body.RootElement.Clone(), token, context.Request.Headers.UserAgent.ToString()));
        context.Response.StatusCode = Refusal?.Status ?? 200;
        await context.Response.WriteAsync(Refusal?.Body ?? JsonSerializer.Serialize(Tunnel));
    }

    public async ValueTask DisposeAsync()
    {
        _closing.TrySetResult();
        await _app.DisposeAsync();
    }

    /// <summary>The server's end of a tunnel.</summary>
    internal sealed class Far(WebSocket socket, HttpContext context)
    {
        private readonly List<TunnelFrame> _frames = [];
        private readonly TaskCompletionSource _ended = new(TaskCreationOptions.RunContinuationsAsynchronously);

        internal Task Ended => _ended.Task;

        internal List<TunnelFrame> Frames
        {
            get { lock (_frames) return [.. _frames]; }
        }

        /// <summary>All that came on a channel so far.</summary>
        internal string Said(byte channel) => Encoding.UTF8.GetString([.. Frames.Where(one => one.Channel == channel).SelectMany(one => one.Payload)]);

        internal async Task UntilAsync(Func<Far, bool> isSo, string what = "the frames")
        {
            using var limit = new CancellationTokenSource(RunningCommand.Soon);
            while (!isSo(this))
            {
                if (limit.IsCancellationRequested) Assert.Fail($"{what} did not come, but {string.Join(' ', Frames.Select(one => $"{one.Channel}:{one.Flags}:{Encoding.UTF8.GetString(one.Payload)}"))}");
                await Task.Delay(5);
            }
        }

        internal async Task ReadAsync()
        {
            var buffer = new byte[64 * 1024];
            using var held = new MemoryStream();
            try
            {
                while (await socket.ReceiveAsync(buffer, CancellationToken.None) is { MessageType: not WebSocketMessageType.Close } got)
                {
                    held.Write(buffer, 0, got.Count);
                    if (!got.EndOfMessage) continue;
                    lock (_frames) _frames.Add(TunnelCodec.DecodeFrame(held.ToArray()));
                    held.SetLength(0);
                }

                if (socket.State == WebSocketState.CloseReceived) await socket.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
            }
            catch (Exception error) when (error is WebSocketException or OperationCanceledException or IOException)
            {
                // Gone without a word.
            }

            _ended.TrySetResult();
        }

        internal Task SendAsync(byte[] message) => socket.SendAsync(message, WebSocketMessageType.Binary, true, CancellationToken.None);

        internal Task SendAsync(byte channel, string text, byte flags = TunnelProtocol.FlagData) =>
            SendAsync(TunnelCodec.EncodeFrame(channel, Encoding.UTF8.GetBytes(text), flags));

        internal Task SayAsync(string text) => socket.SendAsync(Encoding.UTF8.GetBytes(text), WebSocketMessageType.Text, true, CancellationToken.None);

        internal Task CloseAsync(string why = "") => socket.CloseOutputAsync(WebSocketCloseStatus.PolicyViolation, why, CancellationToken.None);

        /// <summary>The line is cut, and nobody says goodbye.</summary>
        internal void Cut() => context.Abort();
    }
}
