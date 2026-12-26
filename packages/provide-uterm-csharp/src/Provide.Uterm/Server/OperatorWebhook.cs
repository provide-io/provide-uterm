//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// A webhook the operator configured (a policy engine), asked over HTTP POST.
/// </summary>
/// <remarks>
/// Its host is checked before each request and only the checked addresses are
/// dialled. With a secret, requests are signed and so must the answers be.
/// </remarks>
public sealed class OperatorWebhook : IDisposable
{
    private const double DefaultTimeoutS = 2.0;

    /// <summary>The most an answer may hold, as in Go (<c>io.LimitReader</c>, 1&lt;&lt;20).</summary>
    private const int MaxAnswerBytes = 1 << 20;

    private readonly HttpClient _http;
    private readonly bool _ownsHttp;

    private readonly EgressProxy? _egressProxy;

    public OperatorWebhook(
        string url,
        string? secret = null,
        double timeoutS = DefaultTimeoutS,
        HttpClient? httpClient = null,
        EgressProxy? egressProxy = null)
    {
        Url = url;
        Secret = secret ?? "";
        TimeoutS = timeoutS <= 0 ? DefaultTimeoutS : timeoutS;
        _ownsHttp = httpClient is null;
        _egressProxy = egressProxy;
        var timeout = TimeSpan.FromSeconds(TimeoutS);
        _http = httpClient ?? new HttpClient(PinnedHttp.CreateHandler(timeout, egressProxy)) { Timeout = timeout };
    }

    public string Url { get; }

    public string Secret { get; }

    public double TimeoutS { get; }

    /// <summary>Whether an answer has to prove that it comes from the holder of the secret.</summary>
    public bool RequireSignedResponse => !string.IsNullOrWhiteSpace(Secret);

    /// <summary>Injectable clock (Unix seconds). Defaults to wall clock.</summary>
    public Func<double> Now { get; set; } = WebhookSigning.WallClock;

    /// <summary>
    /// The body of a 200 answer that verifies, or null for any other outcome, which
    /// the caller must not take for an answer.
    /// </summary>
    public async Task<byte[]?> PostAsync(byte[] body, CancellationToken cancellationToken = default) =>
        await PostAsync(body, cancellationToken, null).ConfigureAwait(false);

    internal async Task<byte[]?> PostAsync(byte[] body, CancellationToken cancellationToken, string? nonce)
    {
        try
        {
            using var request = new HttpRequestMessage(HttpMethod.Post, Url) { Content = new ByteArrayContent(body) };
            request.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
            PinnedHttp.Pin(request, await EgressGuard.AssertWebhookTargetAllowedAsync(Url, _egressProxy).ConfigureAwait(false));
            if (nonce is not null) request.Headers.Add("X-Uterm-Nonce", nonce);
            if (RequireSignedResponse)
            {
                var timestamp = WebhookSigning.FormatTimestamp(Now());
                request.Headers.TryAddWithoutValidation("X-Uterm-Timestamp", timestamp);
                request.Headers.TryAddWithoutValidation(
                    "X-Uterm-Signature", WebhookSigning.BuildWebhookSignature(Secret, body, timestamp));
            }

            using var response = await _http
                .SendAsync(request, HttpCompletionOption.ResponseHeadersRead, cancellationToken)
                .ConfigureAwait(false);
            if ((int)response.StatusCode != 200)
            {
                return null;
            }

            await response.Content.LoadIntoBufferAsync(MaxAnswerBytes, cancellationToken).ConfigureAwait(false);
            var answer = await response.Content.ReadAsByteArrayAsync(cancellationToken).ConfigureAwait(false);
            return Verifies(answer, response.Headers) ? answer : null;
        }
        catch (Exception)
        {
            return null;
        }
    }

    private bool Verifies(byte[] answer, HttpResponseHeaders headers) =>
        !RequireSignedResponse || WebhookSigning.VerifyWebhookSignature(
            Secret, answer, First(headers, "X-Uterm-Signature"), First(headers, "X-Uterm-Timestamp"), WebhookSigning.DefaultMaxAgeS, Now());

    private static string First(HttpResponseHeaders headers, string name) =>
        headers.TryGetValues(name, out var values) ? values.First() : "";

    public void Dispose()
    {
        if (_ownsHttp)
        {
            _http.Dispose();
        }
    }
}
