//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Audit;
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
    /// <summary>
    /// A signature is good from one freshness window before its timestamp until one after,
    /// so for twice as long as that from when it was first seen.
    /// </summary>
    private readonly SeenSignatures _seen = new(2 * WebhookSigning.DefaultMaxAgeS);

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

    /// <summary>Records the same, without the secret or anything the caller sent.</summary>
    public AuditTrail Audit { get; init; } = new();

    public async Task<Principal> AuthenticateAsync(AuthRequest request, CancellationToken cancellationToken = default)
    {
        try
        {
            return await ResolveAsync(request, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            var url = ConnectorSecrets.DisplayUrl(_auth.WebhookIdpUrl!);
            OnFailure($"webhook_auth_failed url={url} error={ex.Message}");
            Audit.Record("auth.webhook_idp_failure", detail: new Dictionary<string, object?>
            {
                ["url"] = url, ["error"] = ex.Message,
            });

            // The caller is nobody, and the server refuses it.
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
        if (!_auth.WebhookIdpRequireSignedResponse)
        {
            return;
        }

        var now = Now();
        var digest = WebhookSigning.VerifiedDigest(
                secret, answer, First(headers, "X-Uterm-Signature"), First(headers, "X-Uterm-Timestamp"), WebhookSigning.DefaultMaxAgeS, now)
            ?? throw new InvalidOperationException("webhook IdP response signature verification failed");
        if (_seen.Contains(digest, now))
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
        if (data.ValueKind != JsonValueKind.Object)
        {
            throw new InvalidOperationException("webhook IdP response is not a JSON object");
        }

        var echoed = Optional(data, "nonce");
        if (echoed is null
            ? _auth.WebhookIdpRequireResponseNonce
            : !CryptographicOperations.FixedTimeEquals(Encoding.UTF8.GetBytes(echoed.Value.ToString()), Encoding.UTF8.GetBytes(nonce)))
        {
            throw new InvalidOperationException("webhook IdP response nonce missing or mismatched");
        }

        // What is not as described is refused, not guessed at: scopes that went missing would
        // be a grant nobody meant.
        var claims = data.TryGetProperty("claims", out var given) ? given : default;
        if (claims.ValueKind is not (JsonValueKind.Undefined or JsonValueKind.Object))
        {
            throw new InvalidOperationException("webhook IdP response claims must be an object");
        }

        return new Principal
        {
            SubjectId = data.TryGetProperty("subject_id", out var subject) && subject.ValueKind == JsonValueKind.String
                && !string.IsNullOrWhiteSpace(subject.GetString())
                    ? subject.GetString()!
                    : throw new InvalidOperationException("webhook IdP response subject_id must be a name"),
            TenantId = Optional(data, "tenant_id") is not { } tenant ? null
                : tenant.ValueKind == JsonValueKind.String && TenantIds.Canonical(tenant.GetString()) == tenant.GetString() ? tenant.GetString()
                : throw new InvalidOperationException("webhook IdP response tenant_id must be the id of a tenant"),
            // Only the roles there are: a service that was taken over mints no other.
            Roles = AuthRoles.FilterKnownRoles(Strings(data, "roles")),
            Scopes = StringSet.Of(Strings(data, "scopes")),
            Claims = claims.ValueKind == JsonValueKind.Undefined
                ? []
                : claims.EnumerateObject().ToDictionary(claim => claim.Name, claim => Frames.FrameCodec.JsonToObject(claim.Value)),
            DisplayName = Optional(data, "display_name") is not { } name ? null
                : name.ValueKind == JsonValueKind.String ? name.GetString()
                : throw new InvalidOperationException("webhook IdP response display_name must be a string"),
        };
    }

    private static JsonElement? Optional(JsonElement data, string name) =>
        data.TryGetProperty(name, out var value) && value.ValueKind != JsonValueKind.Null ? value : null;

    private static string[] Strings(JsonElement data, string name) =>
        !data.TryGetProperty(name, out var value) ? []
        : value.ValueKind == JsonValueKind.Array && value.EnumerateArray().All(item => item.ValueKind == JsonValueKind.String)
            ? [.. value.EnumerateArray().Select(item => item.GetString()!)]
            : throw new InvalidOperationException($"webhook IdP response {name} must be a list of strings");

    public void Dispose() => _http.Dispose();

    /// <summary>
    /// The digests of recent answers. One older than the window is refused for its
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
