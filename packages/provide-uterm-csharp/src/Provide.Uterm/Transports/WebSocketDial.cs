//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text.Json;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Transports;

/// <summary>The server answered, and opened no WebSocket. The message is its reason, or the status alone.</summary>
internal sealed class SocketRefusedException(HttpStatusCode status, string reason) : Exception(reason.Length > 0 ? reason : $"HTTP {(int)status}")
{
    internal HttpStatusCode Status { get; } = status;
}

/// <summary>How every client of ours opens a WebSocket.</summary>
internal static class WebSocketDial
{
    /// <summary>
    /// A <see cref="ClientWebSocket"/> by itself follows redirects, and takes its headers
    /// along: what a client carries is for the server that it was given.
    /// </summary>
    private static readonly SocketsHttpHandler NoRedirects = new() { AllowAutoRedirect = false };

    private static readonly HttpMessageInvoker Dial = new(NoRedirects);

    /// <summary>The longest refusal that is read. A longer one is no reason that anybody gives.</summary>
    private const int MostOfReason = 64 * 1024;

    /// <summary>Connect to this server. A redirect is a failure that names its status, and not where it leads.</summary>
    internal static Task ConnectAsync(ClientWebSocket socket, Uri uri, CancellationToken cancellationToken) =>
        socket.ConnectAsync(uri, Dial, cancellationToken);

    /// <summary>The same for somebody who is told why, if the server says it.</summary>
    /// <exception cref="SocketRefusedException">The server answered, and opened none.</exception>
    internal static async Task ConnectToldAsync(ClientWebSocket socket, Uri uri, CancellationToken cancellationToken)
    {
        using var hearing = new Hearing();
        using var dial = new HttpMessageInvoker(hearing, disposeHandler: false);
        try
        {
            await socket.ConnectAsync(uri, dial, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception) when (hearing.Refusal is { } refusal)
        {
            throw refusal;
        }
    }

    /// <summary>Hears what a server says that opens no WebSocket, of which the socket itself gives the status only.</summary>
    private sealed class Hearing() : DelegatingHandler(new Shared(NoRedirects))
    {
        internal SocketRefusedException? Refusal { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var answer = await base.SendAsync(request, cancellationToken).ConfigureAwait(false);
            if (answer.StatusCode == HttpStatusCode.SwitchingProtocols) return answer;
            var reason = "";
            try
            {
                await using var body = await answer.Content.ReadAsStreamAsync(cancellationToken).ConfigureAwait(false);
                var held = new byte[MostOfReason];
                var count = await body.ReadAtLeastAsync(held, held.Length, throwOnEndOfStream: false, cancellationToken).ConfigureAwait(false);
                reason = ReasonOf(held.AsMemory(0, count));
            }
            catch (Exception error) when (error is IOException or OperationCanceledException or HttpRequestException)
            {
                // It has begun to say something, and has not come to an end.
            }

            Refusal = new(answer.StatusCode, reason);
            return answer;
        }
    }

    /// <summary>The <c>detail</c> of a refusal, as it can be shown; nothing if there is none.</summary>
    internal static string ReasonOf(ReadOnlyMemory<byte> body)
    {
        try
        {
            using var said = JsonDocument.Parse(body);
            return said.RootElement.ValueKind == JsonValueKind.Object
                && said.RootElement.TryGetProperty("detail", out var detail)
                && detail.ValueKind == JsonValueKind.String
                ? PlainText.WithoutControls(detail.GetString()!).Trim()
                : "";
        }
        catch (JsonException)
        {
            return "";
        }
    }

    /// <summary>Passes on to a handler that others use as well, and that outlives this one.</summary>
    private sealed class Shared(SocketsHttpHandler all) : HttpMessageHandler
    {
        private readonly HttpMessageInvoker _all = new(all, disposeHandler: false);

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            _all.SendAsync(request, cancellationToken);
    }
}
