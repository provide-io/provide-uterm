//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// Asks an external service who the caller is. Port of Python's
/// <c>server/auth_webhook.py</c>: a signed question, an answer that must be signed
/// and used once, and nobody signed in if anything about it is wrong.
/// </summary>
public sealed class WebhookIdentityProvider : IAuthenticator, IDisposable
{
    /// <summary>The most an answer may hold, as for the other webhooks of an operator.</summary>
    private const int MaxAnswerBytes = 1 << 20;

    private readonly AuthConfig _auth;
    private readonly EgressProxy? _egressProxy;
    private readonly HttpClient _http;
    private readonly HashSet<string> _forwardHeaders;
    private readonly HashSet<string> _forwardCookies;
    private readonly SeenSignatures _seen = new(WebhookSigning.DefaultMaxAgeS);

    public WebhookIdentityProvider(AuthConfig auth, EgressProxy? egressProxy = null, HttpClient? httpClient = null)
    {
        _auth = auth;
        _egressProxy = egressProxy;
        var timeout = TimeSpan.FromSeconds(auth.WebhookIdpTimeoutS);
        _http = httpClient ?? new HttpClient(PinnedHttp.CreateHandler(timeout, egressProxy)) { Timeout = timeout };

        // What carries the caller's credentials, and what the operator adds: the
        // service sees nothing else of the request.
        _forwardHeaders = new(
            ["authorization", "x-api-key", auth.PrincipalHeader, auth.RoleHeader, .. auth.WebhookIdpForwardHeaders],
            StringComparer.OrdinalIgnoreCase);
        _forwardCookies = new(
            [auth.TokenCookie, auth.PrincipalCookie, auth.RoleCookie, .. auth.WebhookIdpForwardCookies],
            StringComparer.Ordinal);
    }

    /// <summary>Unix seconds, for the signatures. Defaults to the wall clock.</summary>
    public Func<double> Now { get; set; } = WebhookSigning.WallClock;

    /// <summary>Hears of every caller who could not be resolved, and why.</summary>
    public Action<string> OnFailure { get; set; } = _ => { };

    public async Task<Principal> AuthenticateAsync(AuthRequest request, CancellationToken cancellationToken = default)
    {
        try
        {
            return await ResolveAsync(request, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            OnFailure(
                $"webhook_auth_failed url={ConnectorSecrets.DisplayUrl(_auth.WebhookIdpUrl!)} "
                + $"error={ex.Message} on_failure={_auth.WebhookIdpOnFailure}");

            // The same for "deny" and "viewer", as in Python: a server lets the
            // anonymous viewer do no more than somebody it did not recognise.
            return Principal.Anonymous();
        }
    }

    private async Task<Principal> ResolveAsync(AuthRequest request, CancellationToken cancellationToken)
    {
        var url = _auth.WebhookIdpUrl!;
        var secret = _auth.WebhookIdpSecret ?? "";
        var nonce = Convert.ToBase64String(RandomNumberGenerator.GetBytes(18)).Replace('+', '-').Replace('/', '_');
        var body = JsonSerializer.SerializeToUtf8Bytes(new
        {
            headers = request.Headers.Where(h => _forwardHeaders.Contains(h.Key))
                .ToDictionary(h => h.Key.ToLowerInvariant(), h => h.Value),
            cookies = request.Cookies.Where(c => _forwardCookies.Contains(c.Key)).ToDictionary(),
            action = "resolve_principal",
            nonce,
        });

        using var question = new HttpRequestMessage(HttpMethod.Post, url) { Content = new ByteArrayContent(body) };
        question.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
        question.Headers.Add("X-Uterm-Nonce", nonce);
        if (secret.Length > 0)
        {
            var timestamp = WebhookSigning.FormatTimestamp(Now());
            question.Headers.Add("X-Uterm-Timestamp", timestamp);
            question.Headers.Add("X-Uterm-Signature", WebhookSigning.BuildWebhookSignature(secret, body, timestamp));
        }

        PinnedHttp.Pin(question, await EgressGuard.AssertWebhookTargetAllowedAsync(url, _egressProxy).ConfigureAwait(false));
        using var response = await _http
            .SendAsync(question, HttpCompletionOption.ResponseHeadersRead, cancellationToken)
            .ConfigureAwait(false);
        if (!response.IsSuccessStatusCode)
        {
            throw new InvalidOperationException($"HTTP {(int)response.StatusCode}");
        }

        await response.Content.LoadIntoBufferAsync(MaxAnswerBytes, cancellationToken).ConfigureAwait(false);
        var answer = await response.Content.ReadAsByteArrayAsync(cancellationToken).ConfigureAwait(false);
        RequireGenuine(answer, response.Headers, secret);
        return Read(answer, nonce);
    }

    /// <summary>Refuse an answer that is not signed as required, or that was given before.</summary>
    private void RequireGenuine(byte[] answer, HttpResponseHeaders headers, string secret)
    {
        var signature = First(headers, "X-Uterm-Signature");
        var now = Now();
        if (_auth.WebhookIdpRequireSignedResponse && !WebhookSigning.VerifyWebhookSignature(
            secret, answer, signature, First(headers, "X-Uterm-Timestamp"), WebhookSigning.DefaultMaxAgeS, now))
        {
            throw new InvalidOperationException("webhook IdP response signature verification failed");
        }

        // A signature is accepted with or without its prefix, and in any case. Each
        // spelling is the same answer.
        var digest = signature.Trim().ToLowerInvariant();
        digest = digest.StartsWith("sha256=", StringComparison.Ordinal) ? digest["sha256=".Length..].Trim() : digest;
        if (digest.Length > 0 && _seen.Contains(digest, now))
        {
            throw new InvalidOperationException("webhook IdP response replay detected");
        }
    }

    private static string First(HttpResponseHeaders headers, string name) =>
        headers.TryGetValues(name, out var values) ? values.First() : "";

    private Principal Read(byte[] answer, string nonce)
    {
        using var document = JsonDocument.Parse(answer);
        var data = document.RootElement;
        var echoed = Optional(data, "nonce");
        if (echoed is null
            ? _auth.WebhookIdpRequireResponseNonce
            : !CryptographicOperations.FixedTimeEquals(Encoding.UTF8.GetBytes(echoed.Value.ToString()), Encoding.UTF8.GetBytes(nonce)))
        {
            throw new InvalidOperationException("webhook IdP response nonce missing or mismatched");
        }

        return new Principal
        {
            SubjectId = Optional(data, "subject_id")?.GetString()
                ?? throw new InvalidOperationException("webhook IdP response names no subject_id"),
            // Only the roles there are: a service that was taken over mints no other.
            Roles = AuthRoles.FilterKnownRoles(Names(data, "roles")),
            Scopes = StringSet.Of(Names(data, "scopes")),
            Claims = Optional(data, "claims")?.EnumerateObject()
                .ToDictionary(claim => claim.Name, claim => Frames.FrameCodec.JsonToObject(claim.Value)) ?? [],
            DisplayName = Optional(data, "display_name")?.GetString(),
        };
    }

    private static JsonElement? Optional(JsonElement data, string name) =>
        data.TryGetProperty(name, out var value) && value.ValueKind != JsonValueKind.Null ? value : null;

    private static string[] Names(JsonElement data, string name) =>
        [.. Optional(data, name)?.EnumerateArray().Select(item => item.ToString()) ?? []];

    public void Dispose() => _http.Dispose();

    /// <summary>
    /// The signatures of recent answers. One older than the window is refused for its
    /// timestamp, so forgetting it loses nothing. Other processes have their own:
    /// <see cref="AuthConfig.WebhookIdpRequireResponseNonce"/> is for several nodes.
    /// </summary>
    internal sealed class SeenSignatures(double windowS, int most = 4096)
    {
        private readonly Lock _lock = new();
        private readonly HashSet<string> _known = new(StringComparer.Ordinal);
        private readonly Queue<(string Signature, double At)> _order = new();

        /// <summary>Whether the signature is known; it is from now on.</summary>
        internal bool Contains(string signature, double now)
        {
            lock (_lock)
            {
                while (_order.TryPeek(out var oldest) && now - oldest.At > windowS)
                {
                    _known.Remove(_order.Dequeue().Signature);
                }

                if (!_known.Add(signature))
                {
                    return true;
                }

                _order.Enqueue((signature, now));
                if (_order.Count > most)
                {
                    _known.Remove(_order.Dequeue().Signature);
                }

                return false;
            }
        }
    }
}
