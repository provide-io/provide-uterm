//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using System.Net.WebSockets;
using System.Text;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.FileProviders;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using Provide.Uterm.Defaults;
using Provide.Uterm.Server;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm proxy</c>: browsers at a remote telnet host. Port of <c>_cmd_proxy</c>.</summary>
public static class ProxyCommand
{
    internal static readonly Command Spec = new(
        "proxy",
        "browser WS -> remote telnet/SSH (start a WS server)",
        "Accept browser WebSocket connections and proxy them to a remote telnet/SSH host.",
        [
            new("HOST", "remote BBS hostname or IP"),
            new("PORT", "remote BBS port", Kind: ArgumentKind.Whole, Least: 1, Most: IPEndPoint.MaxPort),
            new("--port", $"local HTTP listen port (default: {TerminalDefaults.ProxyPort})", "PORT", "-p", ArgumentKind.Whole, $"{TerminalDefaults.ProxyPort}", Least: 0, Most: IPEndPoint.MaxPort),
            new("--bind", $"bind address (default: {TerminalDefaults.BindAll})", "ADDR", Default: TerminalDefaults.BindAll),
            new("--path", $"WebSocket endpoint path (default: {TerminalDefaults.ProxyWsPath})", "PATH", Default: TerminalDefaults.ProxyWsPath),
            new("--frontend-dir", "serve a page with a terminal from this built frontend directory", "DIR"),
            new("--transport", "outbound transport protocol (default: telnet)", Default: "telnet", Choices: ["telnet", "ssh"]),
        ],
        RunAsync);

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        if (given.Needed("--transport") == "ssh") throw new InvalidOperationException("--transport ssh cannot log in: this command takes no SSH credentials");
        var path = given.Needed("--path");
        if (!path.StartsWith('/') || path.Any(one => one is <= ' ' or > '~' or '?' or '#'))
            throw new UsageException("argument --path: must start with / and have no query, fragment or space");
        var options = new Options
        {
            Host = given.Needed("HOST"),
            BbsPort = given.Port("PORT"),
            Bind = given.Needed("--bind"),
            Port = given.Port("--port"),
            Path = path,
            FrontendDir = given.Said("--frontend-dir"),
        };
        using var stop = new CancellationTokenSource();
        _ = Root.StoppedAsync().ContinueWith(_ => stop.Cancel(), CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
        await RunAsync(options, stop.Token, port =>
        {
            o.WriteLine($"uterm proxy  telnet://{options.Host}:{options.BbsPort}  ->  ws://{options.Bind}:{port}{path}");
            if (options.FrontendDir is null) e.WriteLine("warning: no terminal page: no --frontend-dir");
            else o.WriteLine($"  terminal   http://{options.Bind}:{port}/");
            o.Flush();
        }).ConfigureAwait(false);
        return 0;
    }

    public sealed class Options
    {
        public string Host { get; init; } = "127.0.0.1";
        public int BbsPort { get; init; } = TerminalDefaults.TelnetRemotePort;
        public string Bind { get; init; } = TerminalDefaults.BindAll;
        public int Port { get; init; } = TerminalDefaults.ProxyPort;
        public string Path { get; init; } = TerminalDefaults.ProxyWsPath;
        /// <summary>Built frontend to serve a page with a terminal from; null serves none.</summary>
        public string? FrontendDir { get; init; }
    }

    /// <summary>Build the ASP.NET app for the proxy. Exposed for in-process tests.</summary>
    public static WebApplication Build(Options opts, string[]? urls = null)
    {
        var page = opts.FrontendDir is null
            ? null
            : new UiPages(opts.FrontendDir).TerminalPage($"uterm \u2014 {opts.Host}:{opts.BbsPort}", opts.Path)
                ?? throw new InvalidOperationException("no terminal page in " + opts.FrontendDir);
        var builder = WebApplication.CreateBuilder(new WebApplicationOptions
        {
            Args = Array.Empty<string>(),
            ApplicationName = typeof(ProxyCommand).Assembly.FullName,
        });
        builder.Logging.ClearProviders();
        builder.WebHost.UseKestrel();
        builder.Services.Configure<HostOptions>(host => host.ShutdownTimeout = TimeSpan.FromSeconds(TerminalDefaults.ShutdownLimitS));
        if (urls is { Length: > 0 })
        {
            builder.WebHost.UseUrls(urls);
        }
        else
        {
            builder.WebHost.UseUrls($"http://{opts.Bind}:{opts.Port}");
        }

        builder.Services.Configure<WebSocketOptions>(TerminalDefaults.ConfigureWebSockets);
        var app = builder.Build();
        app.UseWebSockets();
        if (page is not null)
        {
            // Ahead of the routes and never for an upgrade, so the page and the
            // socket may share a path as they can in the reference.
            app.Use((ctx, next) => ctx.Request.Path == "/" && HttpMethods.IsGet(ctx.Request.Method) && !ctx.WebSockets.IsWebSocketRequest
                ? Results.Content(page, "text/html; charset=utf-8").ExecuteAsync(ctx)
                : next(ctx));
            app.UseStaticFiles(new StaticFileOptions
            {
                FileProvider = new PhysicalFileProvider(Path.GetFullPath(opts.FrontendDir!)),
                RequestPath = UiPages.TerminalAssets,
            });
        }

        app.MapGet("/health", () => Results.Json(new { status = "ok", service = "uterm-proxy" }));
        app.Map(opts.Path, async ctx =>
        {
            if (!ctx.WebSockets.IsWebSocketRequest)
            {
                ctx.Response.StatusCode = StatusCodes.Status400BadRequest;
                await ctx.Response.WriteAsync("expected websocket");
                return;
            }

            using var ws = await ctx.WebSockets.AcceptWebSocketAsync();
            await BridgeAsync(ws, opts, ctx.RequestAborted).ConfigureAwait(false);
        });
        return app;
    }

    /// <summary>The port a started <paramref name="app"/> got, which is the asked-for one unless that was 0.</summary>
    internal static int BoundPort(WebApplication app)
    {
        var url = app.Urls.First();
        return int.Parse(url[(url.LastIndexOf(':') + 1)..], CultureInfo.InvariantCulture);
    }

    /// <summary>Serves until cancelled; <paramref name="listening"/> gets the port, once there is one.</summary>
    public static async Task RunAsync(Options opts, CancellationToken cancellationToken = default, Action<int>? listening = null)
    {
        await using var app = Build(opts);
        try
        {
            await app.StartAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // Cancelled before the listener came up (Ctrl-C / test cancellation).
            return;
        }

        listening?.Invoke(BoundPort(app));

        // Cancellation is the normal end: wait for it without an exception.
        var cancelled = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using (cancellationToken.Register(() => cancelled.TrySetResult()).ConfigureAwait(false))
        {
            await cancelled.Task.ConfigureAwait(false);
        }

        await app.StopAsync(CancellationToken.None).ConfigureAwait(false);
    }

    /// <summary>How long one whose connection is lost is still read for what it said last.</summary>
    private static readonly TimeSpan LastOutput = TimeSpan.FromSeconds(2);

    /// <summary>What speaks to the remote host. A seam, so that the bridge can be driven against one in memory.</summary>
    internal static Func<IConnectionTransport> TransportFactory { get; set; } = static () => new TelnetTransport();

    internal static async Task BridgeAsync(WebSocket ws, Options opts, CancellationToken ct)
    {
        var tr = TransportFactory();
        try
        {
            await tr.ConnectAsync(opts.Host, opts.BbsPort, new ConnectOptions(), ct).ConfigureAwait(false);
        }
        catch
        {
            if (ws.State == WebSocketState.Open)
            {
                await ws.CloseAsync(WebSocketCloseStatus.InternalServerError, "upstream connect failed", CancellationToken.None)
                    .ConfigureAwait(false);
            }

            return;
        }

        using var linked = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var token = linked.Token;
        var browserToRemote = Task.Run(async () =>
        {
            var buf = new byte[4096];
            var isLost = false;
            try
            {
                while (!token.IsCancellationRequested && ws.State == WebSocketState.Open)
                {
                    var result = await ws.ReceiveAsync(buf, token).ConfigureAwait(false);
                    if (result.MessageType == WebSocketMessageType.Close)
                    {
                        break;
                    }

                    if (result.Count > 0)
                    {
                        var slice = new byte[result.Count];
                        Buffer.BlockCopy(buf, 0, slice, 0, result.Count);
                        isLost = true;
                        await tr.SendAsync(slice, token).ConfigureAwait(false);
                        isLost = false;
                    }
                }
            }
            catch
            {
            }
            finally
            {
                // One that is gone may have said something before, which the other pump still shows.
                if (isLost) linked.CancelAfter(LastOutput);
                else linked.Cancel();
            }
        }, CancellationToken.None);

        var remoteToBrowser = Task.Run(async () =>
        {
            try
            {
                var poll = TimeSpan.FromMilliseconds(TerminalDefaults.ProxyPollMs);
                while (!token.IsCancellationRequested && ws.State == WebSocketState.Open)
                {
                    byte[] data;
                    try
                    {
                        data = await tr.ReceiveAsync(4096, poll, token).ConfigureAwait(false);
                    }
                    catch
                    {
                        break;
                    }

                    if (data.Length == 0)
                    {
                        continue;
                    }

                    // TEXT frames (UTF-8) to match Python/Go browser frontend.
                    var text = Encoding.UTF8.GetString(data);
                    var bytes = Encoding.UTF8.GetBytes(text);
                    await ws.SendAsync(bytes, WebSocketMessageType.Text, true, token).ConfigureAwait(false);
                }
            }
            catch
            {
            }
            finally
            {
                linked.Cancel();
            }
        }, CancellationToken.None);

        // Either pump ending cancels the other (each cancels the linked source
        // on its way out) and both swallow their own faults, so the join
        // cannot throw and the linked source outlives them.
        await Task.WhenAll(browserToRemote, remoteToBrowser).ConfigureAwait(false);
        try { await tr.DisconnectAsync().ConfigureAwait(false); } catch { /* ignore */ }
        if (tr is IAsyncDisposable ad)
        {
            await ad.DisposeAsync().ConfigureAwait(false);
        }
        else if (tr is IDisposable d)
        {
            d.Dispose();
        }
    }
}
