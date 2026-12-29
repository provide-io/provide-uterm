//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Defaults;

namespace Provide.Uterm.TunnelClient;

/// <summary>
/// The HTTP proxy of <c>uterm inspect</c>: what clients ask of it goes to a port of this machine,
/// and viewers at the other end of a tunnel see it, and may hold, change or drop it. Port of
/// <c>_run_inspect</c> in <c>cli/inspect.py</c>.
/// </summary>
/// <param name="targetPort">Where requests go.</param>
/// <param name="send">Sends a frame through the tunnel.</param>
/// <param name="say">Gets a line for each request and each answer.</param>
public sealed class HttpInspectProxy(int targetPort, InterceptGate gate, Func<byte[], Task> send, Action<string> say) : IAsyncDisposable
{
    /// <summary>The longest body of a request or an answer. All of it is held here.</summary>
    private const int MaxBodyBytes = 64 << 20;

    private const int MaxConnections = 256;

    /// <summary>How long the target may take to answer.</summary>
    private static readonly TimeSpan ToAnswer = TimeSpan.FromMinutes(1);

    private static readonly TimeSpan ToConnect = TimeSpan.FromSeconds(5);

    private readonly HttpMessageInvoker _target = new(new SocketsHttpHandler
    {
        AllowAutoRedirect = false,
        UseCookies = false,
        UseProxy = false,
        ConnectTimeout = ToConnect,
        RequestHeaderEncodingSelector = (_, _) => Encoding.Latin1,
        ResponseHeaderEncodingSelector = (_, _) => Encoding.Latin1,
        ActivityHeadersPropagator = null,
    });

    private WebApplication? _app;
    private int _requests;

    /// <summary>Where this listens, once it does.</summary>
    public int Port { get; private set; }

    /// <summary>Listen at a port of this machine; 0 is a free one.</summary>
    public async Task StartAsync(int port = 0, CancellationToken ct = default)
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.Services.Configure<HostOptions>(host => host.ShutdownTimeout = TimeSpan.FromSeconds(TerminalDefaults.ShutdownLimitS));
        builder.WebHost.ConfigureKestrel(kestrel =>
        {
            kestrel.AddServerHeader = false;
            // Whoever names another host in the target than in the header is a client of a proxy.
            kestrel.AllowHostHeaderOverride = true;
            kestrel.Limits.MaxRequestBodySize = MaxBodyBytes;
            kestrel.Limits.MaxConcurrentConnections = MaxConnections;
            kestrel.RequestHeaderEncodingSelector = _ => Encoding.Latin1;
            kestrel.ResponseHeaderEncodingSelector = _ => Encoding.Latin1;
            kestrel.Listen(IPAddress.Loopback, port);
        });
        var app = builder.Build();
        app.Run(HandleAsync);
        try
        {
            await app.StartAsync(ct).ConfigureAwait(false);
        }
        catch
        {
            await app.DisposeAsync().ConfigureAwait(false);
            throw;
        }

        _app = app;
        Port = new Uri(app.Urls.First()).Port;
    }

    /// <summary>Say what this is, and how requests are treated.</summary>
    internal async Task OpenAsync()
    {
        await TrySendAsync(TunnelControl.OpenHttpFrame(targetPort)).ConfigureAwait(false);
        await TellStateAsync().ConfigureAwait(false);
    }

    /// <summary>Do what a viewer asks for in a message of the tunnel, if it asks for something.</summary>
    internal async Task TakeAsync(byte[] message)
    {
        if (OrderOf(message) is not { } order) return;
        switch (order["type"] as string)
        {
            case "http_action":
                gate.Resolve((string)order["id"]!, InterceptHeaders.ParseActionMessage(order));
                return;
            case "http_intercept_toggle":
                gate.Enabled = (bool)order["enabled"]!;
                break;
            default:
                gate.InspectEnabled = (bool)order["enabled"]!;
                if (!gate.InspectEnabled) gate.Enabled = false;
                break;
        }

        if (!gate.Enabled) gate.CancelAll("forward");
        await TellStateAsync().ConfigureAwait(false);
    }

    /// <summary>Nobody decides any more: nothing is held, and nothing will be.</summary>
    internal void LetGo()
    {
        gate.Enabled = false;
        gate.CancelAll("forward");
    }

    /// <summary>The order in a message: a frame of the HTTP channel, or a text that is JSON and no frame.</summary>
    private static Dictionary<string, object?>? OrderOf(byte[] message)
    {
        var json = message switch
        {
            [TunnelProtocol.ChannelHttp, _, _, ..] => message.AsMemory(2),
            [(byte)'{' or (byte)' ' or (byte)'\t' or (byte)'\r' or (byte)'\n', ..] => message.AsMemory(),
            _ => default,
        };
        if (json.IsEmpty) return null;
        try
        {
            using var said = JsonDocument.Parse(json);
            if (said.RootElement.ValueKind != JsonValueKind.Object) return null;
            var order = ControlChannelCodec.JsonElementToDictionary(said.RootElement);
            return order.GetValueOrDefault("type") switch
            {
                "http_intercept_toggle" or "http_inspect_toggle" when order.GetValueOrDefault("enabled") is bool => order,
                "http_action" when ValidDecision(order) => order,
                _ => null,
            };
        }
        // JsonDocument can defer string decoding until a property is read.
        catch (Exception error) when (error is JsonException or InvalidOperationException)
        {
            return null;
        }
    }

    private static bool ValidDecision(Dictionary<string, object?> order)
    {
        if (order.GetValueOrDefault("id") is not string { Length: > 0 }) return false;
        var action = order.GetValueOrDefault("action");
        if (action is "forward" or "drop") return true;
        if (action is not "modify") return false;
        if (order.TryGetValue("headers", out var raw) &&
            (raw is not Dictionary<string, object?> headers || headers.Values.Any(value => value is not string)))
            return false;

        if (!order.TryGetValue("body_b64", out var body)) return true;
        if (body is not string encoded) return false;
        try
        {
            return Convert.ToBase64String(Convert.FromBase64String(encoded)) == encoded;
        }
        catch (FormatException)
        {
            return false;
        }
    }

    private Task TellStateAsync() => TellAsync(new()
    {
        ["type"] = "http_intercept_state",
        ["enabled"] = gate.Enabled,
        ["inspect_enabled"] = gate.InspectEnabled,
        ["timeout_s"] = gate.TimeoutS,
        ["timeout_action"] = gate.TimeoutAction,
    });

    private Task TellAsync(Dictionary<string, object?> what) =>
        TrySendAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelHttp, JsonSerializer.SerializeToUtf8Bytes(what)));

    private Task LogAsync(string line)
    {
        say(line);
        return TrySendAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, Encoding.UTF8.GetBytes(line + "\n")));
    }

    /// <summary>Without a tunnel there are no viewers, and the traffic goes on.</summary>
    private async Task TrySendAsync(byte[] frame)
    {
        try
        {
            await send(frame).ConfigureAwait(false);
        }
        catch (Exception error) when (Client.IsEnd(error))
        {
            // Nobody sees it.
        }
    }

    private static double Now() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;

    /// <summary>The headers as an event has them: one value for a name, however often it was sent.</summary>
    private static Dictionary<string, string> Shown(IEnumerable<(string Name, string Value)> headers) =>
        headers.GroupBy(one => one.Name.ToLowerInvariant()).ToDictionary(one => one.Key, one => string.Join(", ", one.Select(line => line.Value)));

    // --- a request ---

    private sealed record Asked(string Id, string Method, string Path, string Target);

    private async Task HandleAsync(HttpContext context)
    {
        var request = context.Request;
        byte[] body;
        try
        {
            using var held = new MemoryStream();
            await request.Body.CopyToAsync(held, context.RequestAborted).ConfigureAwait(false);
            body = held.ToArray();
        }
        catch (BadHttpRequestException refused)
        {
            await AnswerAsync(context, refused.StatusCode, "Request body refused").ConfigureAwait(false);
            return;
        }

        // Only a target that starts with a slash can follow the address of the target:
        // "@elsewhere/" would make that a user name.
        var raw = context.Features.GetRequiredFeature<IHttpRequestFeature>().RawTarget;
        var target = RequestPath(raw.StartsWith('/') ? raw : $"{request.Path.ToUriComponent()}{request.QueryString.ToUriComponent()}");
        if (target.IndexOf('?', StringComparison.Ordinal) == target.Length - 1) target = target[..^1];
        var asked = new Asked($"r{Interlocked.Increment(ref _requests)}", request.Method, target.Split('?')[0], target);
        var headers = request.Headers.SelectMany(one => one.Value.Select(value => (one.Key, value ?? ""))).ToList();

        // Held before it is told of, so that no decision comes too early.
        var isShown = gate.InspectEnabled;
        var decided = isShown && gate.Enabled ? gate.AwaitDecisionAsync(asked.Id, context.RequestAborted) : null;
        if (isShown)
        {
            var shown = Shown(headers);
            var told = new Dictionary<string, object?>
            {
                ["type"] = "http_req",
                ["id"] = asked.Id,
                ["ts"] = Now(),
                ["method"] = asked.Method,
                ["url"] = asked.Target,
                ["headers"] = shown,
                ["intercepted"] = decided is not null,
            };
            HttpTraffic.AddBody(told, body, shown.GetValueOrDefault("content-type", ""));
            await TellAsync(told).ConfigureAwait(false);
            await LogAsync(HttpTraffic.LogLine(asked.Method, asked.Path, null, null, body.Length)).ConfigureAwait(false);
        }

        var decision = decided is null ? null : await decided.ConfigureAwait(false);
        if (decision?.Action == "drop")
        {
            await AnswerAsync(context, StatusCodes.Status502BadGateway, "Request dropped by interceptor").ConfigureAwait(false);
            await TellAsync(new()
            {
                ["type"] = "http_res",
                ["id"] = asked.Id,
                ["ts"] = Now(),
                ["status"] = StatusCodes.Status502BadGateway,
                ["status_text"] = "Dropped",
                ["headers"] = new Dictionary<string, string>(),
                ["body_size"] = 0,
                ["duration_ms"] = 0,
            }).ConfigureAwait(false);
            return;
        }

        var forwarded = decision?.Headers?.Select(one => (one.Key, one.Value)) ?? ForwardedRequestHeaders(HttpTraffic.PassedOn(headers));
        await ForwardAsync(context, asked, [.. forwarded], decision?.Body ?? body).ConfigureAwait(false);
    }

    private static Task AnswerAsync(HttpContext context, int status, string text)
    {
        context.Response.StatusCode = status;
        context.Response.ContentType = "text/plain";
        context.Response.ContentLength = Encoding.UTF8.GetByteCount(text);
        return context.Response.WriteAsync(text, Encoding.UTF8);
    }

    private async Task ForwardAsync(HttpContext context, Asked asked, List<(string Name, string Value)> headers, byte[] body)
    {
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(context.RequestAborted);
        limit.CancelAfter(ToAnswer);
        var clock = Stopwatch.StartNew();
        HttpResponseMessage answer;
        byte[] came;
        try
        {
            using var request = RequestOf(asked, headers, body);
            answer = await _target.SendAsync(request, limit.Token).ConfigureAwait(false);
            came = await BodyOfAsync(answer, limit.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is HttpRequestException or IOException or OperationCanceledException or SocketException)
        {
            if (!context.RequestAborted.IsCancellationRequested) await AnswerAsync(context, StatusCodes.Status502BadGateway, $"Bad Gateway: {error.Message}").ConfigureAwait(false);
            return;
        }

        using (answer)
        {
            var took = clock.Elapsed.TotalMilliseconds;
            var lines = answer.Headers.NonValidated.Concat(answer.Content.Headers.NonValidated)
                .SelectMany(one => one.Value.Select(value => (one.Key, value))).ToList();
            var shown = Shown(lines);
            var plain = HttpTraffic.Decoded(came, shown.GetValueOrDefault("content-encoding", ""), MaxBodyBytes);
            var (status, reason) = ((int)answer.StatusCode, answer.ReasonPhrase ?? "");
            if (gate.InspectEnabled)
            {
                var told = new Dictionary<string, object?>
                {
                    ["type"] = "http_res",
                    ["id"] = asked.Id,
                    ["ts"] = Now(),
                    ["status"] = status,
                    ["status_text"] = reason,
                    ["headers"] = shown,
                    ["duration_ms"] = Math.Round(took, 1),
                };
                HttpTraffic.AddBody(told, plain ?? came, shown.GetValueOrDefault("content-type", ""));
                await TellAsync(told).ConfigureAwait(false);
                await LogAsync(HttpTraffic.LogLine(asked.Method, asked.Path, status, took, (plain ?? came).Length)).ConfigureAwait(false);
            }

            context.Response.StatusCode = status;
            context.Features.GetRequiredFeature<IHttpResponseFeature>().ReasonPhrase = reason;
            // A body that cannot be decoded goes back as it came, and is what it says it is.
            var back = HttpTraffic.PassedOn(lines);
            foreach (var line in (plain is null ? back : ForwardedResponseHeaders(back)).GroupBy(one => one.Name, StringComparer.OrdinalIgnoreCase))
            {
                context.Response.Headers[line.Key] = line.Select(one => one.Value).ToArray();
            }

            var said = plain ?? came;
            if (said.Length == 0) return;
            context.Response.ContentLength = said.Length;
            await context.Response.Body.WriteAsync(said, context.RequestAborted).ConfigureAwait(false);
        }
    }

    private HttpRequestMessage RequestOf(Asked asked, List<(string Name, string Value)> headers, byte[] body)
    {
        var at = new Uri($"http://{TerminalDefaults.ServerHost}:{targetPort}{asked.Target}", new UriCreationOptions { DangerousDisablePathAndQueryCanonicalization = true });
        var request = new HttpRequestMessage(new HttpMethod(asked.Method), at);
        if (body.Length > 0) request.Content = new ByteArrayContent(body);
        foreach (var (name, value) in headers)
        {
            // One that describes a body, which the request need not have.
            if (!request.Headers.TryAddWithoutValidation(name, value)) (request.Content ??= new ByteArrayContent([])).Headers.TryAddWithoutValidation(name, value);
        }

        return request;
    }

    private static async Task<byte[]> BodyOfAsync(HttpResponseMessage answer, CancellationToken ct)
    {
        await using var body = await answer.Content.ReadAsStreamAsync(ct).ConfigureAwait(false);
        using var held = new MemoryStream();
        var buffer = new byte[64 * 1024];
        while (await body.ReadAsync(buffer, ct).ConfigureAwait(false) is var count and > 0)
        {
            if (held.Length + count > MaxBodyBytes) throw new IOException("the body is too large");
            held.Write(buffer, 0, count);
        }

        return held.ToArray();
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

    public async ValueTask DisposeAsync()
    {
        if (_app is { } app)
        {
            await app.StopAsync().ConfigureAwait(false);
            await app.DisposeAsync().ConfigureAwait(false);
        }

        _app = null;
        _target.Dispose();
    }
}
