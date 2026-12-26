//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Net.Security;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;
using Org.BouncyCastle.Crypto.Parameters;
using Provide.Uterm.Defaults;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.SshLogin;

/// <summary>The server could not be asked, or what it said is no answer: any status that is not looked for.</summary>
internal class NoAnswerException : Exception;

/// <summary>A <see cref="NoAnswerException"/> of a server without such doors.</summary>
internal sealed class NoSshLoginException : NoAnswerException;

/// <summary>The server does not let this person in, or no longer.</summary>
internal sealed class NotLetInException : Exception;

/// <summary>This person may not open the session.</summary>
internal sealed class NotOpenedException : Exception;

/// <summary>Somebody at the gateway: the key they hold, and where they are.</summary>
internal sealed record Visitor(string Fingerprint, string Address);

/// <summary>Whom a key stands for, as the server says, and what they may open.</summary>
internal sealed record Person(string Subject, string Role, IReadOnlyList<(string SessionId, string DisplayName)> Sessions)
{
    /// <summary>The person in <paramref name="answer"/>, or null if anything is missing or of another type.</summary>
    internal static Person? In(JsonElement answer) =>
        Text(answer, "subject") is { } subject
        && Text(answer, "role") is { } role
        && answer.TryGetProperty("sessions", out var rows)
        && rows.ValueKind == JsonValueKind.Array
        && rows.EnumerateArray().Select(row => (Text(row, "session_id"), Text(row, "display_name"))).ToList() is var sessions
        && sessions.All(row => row is (not null, not null))
            ? new(subject, role, [.. sessions.Select(row => (row.Item1!, row.Item2!))])
            : null;

    private static string? Text(JsonElement of, string name) =>
        of.ValueKind == JsonValueKind.Object && of.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.String ? value.GetString() : null;
}

/// <summary>
/// The one server that a gateway stands in front of. No proxy is used and no redirect is
/// followed: a pass goes to the configured server alone. Port of <c>gateway/server_client.py</c>.
/// </summary>
internal sealed class ServerClient : IDisposable
{
    internal const string UnsafeAddress = "the server's address must be https, unless its host is loopback";

    /// <summary>How long the server has to answer, and how much it may say.</summary>
    private static readonly TimeSpan AnswerLimit = TimeSpan.FromSeconds(10);
    private const int MaxAnswerBytes = 4 * 1024 * 1024;

    private const string NoEncoding = "identity";

    private static readonly Provide.Telemetry.Logger Log = Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.gateway");

    private readonly string _gatewayId;
    private readonly string _audience;
    private readonly ECPrivateKeyParameters _key;
    private readonly TimeProvider _clock;
    private readonly HttpClient _http;

    /// <param name="url">The address of the server.</param>
    /// <param name="gatewayId">The id of this gateway in the server's configuration.</param>
    /// <param name="key">What signs its passes.</param>
    /// <param name="caFile">The authority of the server's certificate, which alone counts then.</param>
    /// <param name="clock">When a pass is made.</param>
    /// <exception cref="FormatException">The address, the id or the file cannot be used.</exception>
    internal ServerClient(string url, string gatewayId, ECPrivateKeyParameters key, string? caFile = null, TimeProvider? clock = null)
    {
        if (!GatewayRules.IsGatewayId(gatewayId)) throw new FormatException("a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -");
        (_audience, Url) = AddressOf(url);
        (_gatewayId, _key, _clock) = (gatewayId, key, clock ?? TimeProvider.System);
        _http = Http(caFile);
    }

    internal string Url { get; }

    /// <summary>Where a person registers a key.</summary>
    internal string KeysPage => Url + Server.UtermServer.SshKeysPage;

    /// <summary>The origin of a server, and its address as other addresses begin with it.</summary>
    /// <exception cref="FormatException">It cannot be read, or what is sent there could be read on the way.</exception>
    internal static (string Origin, string Base) AddressOf(string url)
    {
        var origin = GatewayPass.AudienceOf(url);
        return GatewayPass.IsSafeOrigin(origin)
            ? (origin, origin + new Uri(url).AbsolutePath.TrimEnd('/'))
            : throw new FormatException(UnsafeAddress);
    }

    /// <summary>Asks a server and nobody else.</summary>
    internal static HttpClient Http(string? caFile)
    {
        var handler = new SocketsHttpHandler { AllowAutoRedirect = false, UseProxy = false, UseCookies = false, ActivityHeadersPropagator = null };
        if (caFile is not null) handler.SslOptions = new SslClientAuthenticationOptions { CertificateChainPolicy = Trusts(caFile) };
        return new(handler) { Timeout = AnswerLimit, MaxResponseContentBufferSize = MaxAnswerBytes };
    }

    /// <summary>The status and the JSON of an answer.</summary>
    /// <exception cref="NoAnswerException">There is none.</exception>
    internal static async Task<(HttpStatusCode Status, JsonElement Answer)> AskAsync(
        HttpClient http, HttpMethod method, string url, string authorization, object? body = null, CancellationToken cancellationToken = default)
    {
        try
        {
            using var request = new HttpRequestMessage(method, url);
            request.Headers.TryAddWithoutValidation("Authorization", authorization);
            // What is compressed could be short and still fill the memory.
            request.Headers.AcceptEncoding.Add(new StringWithQualityHeaderValue(NoEncoding));
            if (body is not null) request.Content = JsonContent.Create(body);
            using var response = await http.SendAsync(request, cancellationToken).ConfigureAwait(false);
            if (response.Content.Headers.ContentEncoding.Any(one => one != NoEncoding)) throw new JsonException("the answer is compressed");
            using var answer = JsonDocument.Parse(await response.Content.ReadAsByteArrayAsync(cancellationToken).ConfigureAwait(false));
            return (response.StatusCode, answer.RootElement.Clone());
        }
        catch (Exception unanswered) when (unanswered is HttpRequestException or JsonException
            || (unanswered is OperationCanceledException && !cancellationToken.IsCancellationRequested))
        {
            Warn("gateway_no_answer", "error", unanswered.GetType().Name);
            throw new NoAnswerException();
        }
    }

    /// <summary>Whether the key opens anything.</summary>
    /// <exception cref="NoAnswerException">The server does not say. A 401 here is about this gateway, not about the key.</exception>
    internal async Task<bool> IsKnownAsync(Visitor visitor, CancellationToken cancellationToken)
    {
        var (status, answer) = await AskAsync(_http, HttpMethod.Post, $"{Url}/api/gateway/key", Pass(GatewayPass.ActKey, visitor), cancellationToken: cancellationToken)
            .ConfigureAwait(false);
        return status == HttpStatusCode.OK
            && answer.ValueKind == JsonValueKind.Object
            && answer.TryGetProperty("known", out var known)
            && known.ValueKind is JsonValueKind.True or JsonValueKind.False
                ? known.GetBoolean()
                : throw NoAnswer("gateway_key_not_checked", status);
    }

    /// <summary>Who the holder of the key is, and what they may open.</summary>
    internal async Task<Person> PersonAsync(Visitor visitor, CancellationToken cancellationToken)
    {
        var (status, answer) = await AskAsync(_http, HttpMethod.Get, $"{Url}/api/gateway/sessions", Pass(GatewayPass.ActSessions, visitor), cancellationToken: cancellationToken)
            .ConfigureAwait(false);
        if (status == HttpStatusCode.Unauthorized) throw new NotLetInException();
        return (status == HttpStatusCode.OK ? Person.In(answer) : null) ?? throw NoAnswer("gateway_sessions_not_told", status);
    }

    /// <summary>The terminal socket of a session, opened for the holder of the key.</summary>
    internal async Task<ClientWebSocket> TerminalAsync(Visitor visitor, string sessionId, CancellationToken cancellationToken)
    {
        var socket = new ClientWebSocket();
        try
        {
            socket.Options.SetRequestHeader("Authorization", Pass(GatewayPass.ActOpen, visitor, sessionId));
            socket.Options.CollectHttpResponseDetails = true;
            socket.Options.KeepAliveInterval = TimeSpan.FromSeconds(TerminalDefaults.WsPingInterval);
            socket.Options.KeepAliveTimeout = TimeSpan.FromSeconds(TerminalDefaults.WsPingTimeout);
            using var late = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            late.CancelAfter(AnswerLimit);
            await socket.ConnectAsync(new Uri($"ws{Url["http".Length..]}/ws/browser/{Uri.EscapeDataString(sessionId)}/term"), _http, late.Token).ConfigureAwait(false);
            return socket;
        }
        catch (Exception refused) when (refused is WebSocketException || (refused is OperationCanceledException && !cancellationToken.IsCancellationRequested))
        {
            var status = socket.HttpStatusCode;
            socket.Dispose();
            if (status == HttpStatusCode.Unauthorized) throw new NotLetInException();
            // A server says so here or, once the socket is open, with a 1008.
            if (status == HttpStatusCode.Forbidden) throw new NotOpenedException();
            Warn("gateway_no_terminal", "status", (int)status);
            throw new NoAnswerException();
        }
        catch
        {
            socket.Dispose();
            throw;
        }
    }

    public void Dispose() => _http.Dispose();

    internal static void Warn(string message, string name, object? value) => Log.Warn(message, new Dictionary<string, object?> { [name] = value });

    private static NoAnswerException NoAnswer(string message, HttpStatusCode status)
    {
        Warn(message, "status", (int)status);
        return status == HttpStatusCode.NotFound ? new NoSshLoginException() : new NoAnswerException();
    }

    private static X509ChainPolicy Trusts(string caFile)
    {
        var policy = new X509ChainPolicy { TrustMode = X509ChainTrustMode.CustomRootTrust, RevocationMode = X509RevocationMode.NoCheck };
        try
        {
            policy.CustomTrustStore.ImportFromPemFile(caFile);
        }
        catch (CryptographicException)
        {
            policy.CustomTrustStore.Clear();
        }

        return policy.CustomTrustStore.Count > 0 ? policy : throw new FormatException($"{caFile} holds no certificate");
    }

    private string Pass(string act, Visitor visitor, string? sessionId = null) =>
        GatewayPass.Make(_key, _gatewayId, _audience, act, visitor.Fingerprint, visitor.Address, _clock.GetUtcNow().ToUnixTimeSeconds(), sessionId);
}
