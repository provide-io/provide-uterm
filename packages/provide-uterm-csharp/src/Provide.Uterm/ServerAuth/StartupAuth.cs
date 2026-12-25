//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// The auth settings a server refuses to start with. Port of Python's
/// <c>server/app/auth.py</c> <c>_validate_auth_config</c>.
/// </summary>
internal static class StartupAuth
{
    /// <summary>
    /// The lowest floor that common encodings of 128 bits all reach. RFC 8725 §3.5
    /// asks 256 bits of an HS256 key.
    /// </summary>
    private const int MinSecretChars = 32;

    private static readonly string[] LoopbackHosts = ["127.0.0.1", "localhost", "::1"];

    private static readonly string[] Modes = ["dev_token", "jwt", "header", "api_key", "webhook"];

    private static readonly string[] Placeholders =
    [
        "key", "token", "secret", "secret123", "dummy-token", "dummy-secret",
        "worker-token", "worker-secret", "jwt-secret", "jwt-secret-key",
    ];

    private static readonly string[] PlaceholderMarkers =
        ["change-me", "changeme", "placeholder", "replace-me", "replace_with", "replace-with"];

    /// <summary>
    /// Refuse settings nobody may serve with, and set up the <c>dev_token</c>
    /// identity provider where it is asked for. Returns its token, or null.
    /// </summary>
    internal static string? Prepare(UtermServerConfig config)
    {
        var auth = config.Auth;
        RefuseUnusableIdentityProvider(auth);
        var host = Normal(config.Server.Host);
        string? devToken = null;
        if (Normal(auth.Mode) == "dev_token")
        {
            if (!IsLoopback(host))
            {
                throw new InvalidOperationException(
                    "auth.mode='dev_token' is only permitted when server.host is a loopback address "
                    + $"(127.0.0.1, localhost, or ::1). Got: {host}");
            }

            devToken = DevIdp.Setup(auth); // which makes the mode jwt
        }

        var mode = Normal(auth.Mode);
        if (mode is "dev" or "none")
        {
            throw new ArgumentException(
                "AUTH_MODE=dev and 'none' have been removed for security reasons. "
                + "Use 'dev_token' for local development or 'jwt' for production.");
        }

        if (!Modes.Contains(mode))
        {
            throw new ArgumentException(
                $"auth.mode must be one of {string.Join(", ", Modes.Select(PyText.PyRepr))}; got: {PyText.PyRepr(mode)}");
        }

        if (mode == "header")
        {
            RefuseUntrustedHeaders(auth, host);
        }

        if (auth.IdentityProvider == "webhook" && string.IsNullOrEmpty(auth.WebhookIdpUrl))
        {
            throw new ArgumentException("auth.webhook_idp_url is required when auth.identity_provider='webhook'");
        }

        if (IsBlank(auth.WorkerBearerToken))
        {
            throw new ArgumentException($"auth.worker_bearer_token is required when auth.mode='{mode}'");
        }

        if (auth.RequireJwtInProduction || !IsLoopback(host))
        {
            RefuseWeakSecrets(auth, mode);
        }

        if (mode == "jwt")
        {
            RefuseUnusableJwt(auth);
        }

        return devToken;
    }

    /// <summary>What pydantic refuses in Python, before anything else is looked at.</summary>
    private static void RefuseUnusableIdentityProvider(AuthConfig auth)
    {
        if (auth.IdentityProvider is not ("local" or "webhook"))
        {
            throw new ArgumentException("auth.identity_provider: Input should be 'local' or 'webhook'");
        }

        if (auth.WebhookIdpOnFailure is not ("deny" or "viewer"))
        {
            throw new ArgumentException("auth.webhook_idp_on_failure: Input should be 'deny' or 'viewer'");
        }

        SecureUrl.Require(auth.WebhookIdpUrl, "auth.webhook_idp_url");
        SecureUrl.Require(auth.JwtJwksUrl, "auth.jwt_jwks_url");
        if (auth.IdentityProvider == "webhook" && auth.WebhookIdpRequireSignedResponse && IsBlank(auth.WebhookIdpSecret))
        {
            throw new ArgumentException(
                "requiring a signed IdP response needs auth.webhook_idp_secret; set the secret or "
                + "set auth.webhook_idp_require_signed_response=false to disable verification");
        }
    }

    /// <summary>In header mode the caller is whoever the headers say.</summary>
    private static void RefuseUntrustedHeaders(AuthConfig auth, string host)
    {
        if (!auth.HeaderModeAcknowledged)
        {
            throw new ArgumentException(
                "auth.mode='header' requires auth.header_mode_acknowledged=true. "
                + "This mode trusts X-Principal/X-Role from all callers — only safe behind a reverse proxy.");
        }

        if (!IsLoopback(host) && auth.TrustedProxyIps.Count == 0)
        {
            throw new ArgumentException(
                $"auth.mode='header' on a non-loopback bind ({PyText.PyRepr(host)}) requires "
                + "auth.trusted_proxy_ips to be set to the source IP(s) of the trusted "
                + "reverse proxy/load balancer.  Without an IP allowlist, any caller "
                + "that can reach the listener can claim any role via X-Uterm-Role.");
        }

        var trusted = auth.TrustedProxyIps.Count == 0
            ? "all callers"
            : "trusted proxy IPs " + string.Join(", ", auth.TrustedProxyIps.Order(StringComparer.Ordinal));
        Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.server").Warn(
            $"auth_mode=header: trusting X-Principal/X-Role headers from {trusted}. "
            + "This mode MUST run behind a reverse proxy that sets these headers. "
            + "Direct exposure allows any client to claim any identity.");
    }

    private static void RefuseWeakSecrets(AuthConfig auth, string mode)
    {
        if (IsPlaceholder(auth.WorkerBearerToken))
        {
            throw new ArgumentException(
                $"auth.worker_bearer_token uses a known placeholder value when auth.mode='{mode}'. "
                + "Set a high-entropy runtime token.");
        }

        if (IsShort(auth.WorkerBearerToken))
        {
            throw new ArgumentException(
                $"auth.worker_bearer_token is shorter than {MinSecretChars} characters when "
                + $"auth.mode='{mode}' on a non-loopback host. {LongerSecret}");
        }

        if (mode == "jwt" && IsPlaceholder(auth.JwtPublicKeyPem))
        {
            throw new ArgumentException(
                "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. "
                + "Set a real JWT public key or HS256 shared secret.");
        }

        var hmac = auth.JwtAlgorithms.Any(name => Normal(name).StartsWith("hs", StringComparison.Ordinal));
        var key = PyText.PyStrip(auth.JwtPublicKeyPem ?? "");
        if (mode == "jwt" && hmac && !key.StartsWith("-----BEGIN", StringComparison.Ordinal) && IsShort(key))
        {
            throw new ArgumentException(
                $"auth.jwt_public_key_pem is an HMAC shared secret shorter than {MinSecretChars} "
                + "characters. RFC 8725 §3.5 requires HS256 keys ≥256 bits — use a longer secret or switch "
                + "to an asymmetric algorithm (RS256/ES256).");
        }

        if (auth.IdentityProvider != "webhook")
        {
            return;
        }

        if (IsPlaceholder(auth.WebhookIdpSecret))
        {
            throw new ArgumentException(
                "auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy runtime secret.");
        }

        if (IsShort(auth.WebhookIdpSecret))
        {
            throw new ArgumentException(
                $"auth.webhook_idp_secret is shorter than {MinSecretChars} characters when "
                + $"auth.identity_provider='webhook' on a non-loopback host. {LongerSecret}");
        }
    }

    private const string LongerSecret =
        "Use at least 32 chars of high-entropy material "
        + "(e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`).";

    private static void RefuseUnusableJwt(AuthConfig auth)
    {
        if (auth.JwtAlgorithms.Count == 0)
        {
            throw new ArgumentException("auth.jwt_algorithms must not be empty when auth.mode='jwt'");
        }

        if (auth.JwtAlgorithms.Any(name => Normal(name) == "none"))
        {
            throw new ArgumentException("'none' is not permitted in auth.jwt_algorithms");
        }

        if (IsBlank(auth.JwtPublicKeyPem) && string.IsNullOrEmpty(auth.JwtJwksUrl))
        {
            throw new ArgumentException("configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'");
        }

        JwtKeys.RefuseAlgorithmConfusion(auth);
    }

    internal static bool IsLoopback(string host) => LoopbackHosts.Contains(Normal(host));

    internal static string Normal(string text) => PyText.PyStrip(text).ToLowerInvariant();

    /// <summary>Whether a secret is missing. Whitespace is none: anybody can guess it.</summary>
    internal static bool IsBlank(string? value) => PyText.PyStrip(value ?? "").Length == 0;

    private static bool IsPlaceholder(string? value)
    {
        var text = Normal(value ?? "");
        return Placeholders.Contains(text)
            || PlaceholderMarkers.Any(marker => text.Contains(marker, StringComparison.Ordinal));
    }

    /// <summary>Counted in characters, not in UTF-16 units. An absent secret is not a short one.</summary>
    private static bool IsShort(string? value) =>
        (value ?? "").EnumerateRunes().Count() is > 0 and < MinSecretChars;
}
