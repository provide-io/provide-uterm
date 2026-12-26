//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Tomlyn.Model;
using static Provide.Uterm.ServerConfig.ConfigLoader;

namespace Provide.Uterm.ServerConfig;

/// <summary>Reads the <c>[auth]</c> table of <c>server.toml</c>.</summary>
internal static class AuthLoader
{
    internal static void Apply(AuthConfig a, TomlTable t)
    {
        Take<string>(t, "mode", v => a.Mode = v);
        Take<string>(t, "principal_header", v => a.PrincipalHeader = v);
        Take<string>(t, "tenant_header", v => a.TenantHeader = v);
        Take<string>(t, "role_header", v => a.RoleHeader = v);
        Take<string>(t, "tenant_cookie", v => a.TenantCookie = v);
        Take<string>(t, "jwt_issuer", v => a.JwtIssuer = v);
        Take<string>(t, "jwt_audience", v => a.JwtAudience = v);
        Take<string>(t, "jwt_public_key_pem", v => a.JwtPublicKeyPem = v);
        Take<string>(t, "jwt_jwks_url", v => a.JwtJwksUrl = v);
        Take<string>(t, "worker_bearer_token", v => a.WorkerBearerToken = v);
        Take<bool>(t, "api_keys_enabled", v => a.ApiKeysEnabled = v);
        Take<bool>(t, "require_jwt_in_production", v => a.RequireJwtInProduction = v);
        Take<bool>(t, "header_mode_acknowledged", v => a.HeaderModeAcknowledged = v);
        Take<bool>(t, "allow_adhoc_browser_observers", v => a.AllowAdhocBrowserObservers = v);
        Take<string>(t, "jwt_tenant_claim", v => a.JWTTenantClaim = v);
        Take<long>(t, "clock_skew_seconds", v => a.ClockSkewSeconds = Clamped(v));
        Take<List<object>>(t, "trusted_proxy_ips", v => a.TrustedProxyIps = Texts(v));

        Take<List<object>>(t, "jwt_algorithms", v => a.JwtAlgorithms = Texts(v));

        // The cookie names header/cookie auth actually reads (LocalIdentity), and
        // the JWT claim names that decide roles and scopes. All had properties and
        // readers; none had a way in from a file, so a deployment whose IdP uses
        // "groups" instead of "roles" resolved no roles at all and every operator
        // was silently demoted to viewer.
        Take<string>(t, "principal_cookie", v => a.PrincipalCookie = v);
        Take<string>(t, "role_cookie", v => a.RoleCookie = v);
        Take<string>(t, "surface_cookie", v => a.SurfaceCookie = v);
        Take<string>(t, "token_cookie", v => a.TokenCookie = v);
        Take<string>(t, "jwt_roles_claim", v => a.JwtRolesClaim = v);
        Take<string>(t, "jwt_scopes_claim", v => a.JwtScopesClaim = v);
        Take<string>(t, "identity_provider", v => a.IdentityProvider = v);
        Take<string>(t, "webhook_idp_url", v => a.WebhookIdpUrl = v);
        Take<string>(t, "webhook_idp_secret", v => a.WebhookIdpSecret = v);
        Take<double>(t, "webhook_idp_timeout_s", v => a.WebhookIdpTimeoutS = v);
        Take<bool>(t, "webhook_idp_require_signed_response", v => a.WebhookIdpRequireSignedResponse = v);
        Take<bool>(t, "webhook_idp_require_response_nonce", v => a.WebhookIdpRequireResponseNonce = v);
        Take<List<object>>(t, "webhook_idp_forward_headers", v => a.WebhookIdpForwardHeaders = Texts(v));
        Take<List<object>>(t, "webhook_idp_forward_cookies", v => a.WebhookIdpForwardCookies = Texts(v));
        Take<string>(t, "jwt_default_role", v => a.JwtDefaultRole = v);
        Take<string>(t, "cf_access_team_domain", v => a.CfAccessTeamDomain = v);
        Take<List<object>>(t, "gateways", v => a.Gateways = v.Cast<TomlTable>().Select(GatewayRules.Build).ToList());
        Take<long>(t, "ssh_key_max_idle_days", v => a.SshKeyMaxIdleDays = (int)v);
        ApplyCfAccessTeamDomain(a);
    }

    /// <summary>
    /// Fills empty JwtJwksUrl / JwtIssuer from a Cloudflare Access team domain.
    /// Explicit operator values always win. Default JwtIssuer "provide-uterm" is
    /// non-empty, so operators must clear jwt_issuer for team-domain issuer fill
    /// (same as Go).
    /// </summary>
    internal static void ApplyCfAccessTeamDomain(AuthConfig a)
    {
        var team = (a.CfAccessTeamDomain ?? "").Trim();
        if (team.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
            team = team["https://".Length..];
        else if (team.StartsWith("http://", StringComparison.OrdinalIgnoreCase))
            team = team["http://".Length..];

        var slash = team.IndexOf('/');
        if (slash >= 0) team = team[..slash];
        if (team.EndsWith(".cloudflareaccess.com", StringComparison.OrdinalIgnoreCase))
            team = team[..^".cloudflareaccess.com".Length];

        team = team.Trim();
        if (team.Length == 0) return;

        if (string.IsNullOrWhiteSpace(a.JwtJwksUrl))
            a.JwtJwksUrl = $"https://{team}.cloudflareaccess.com/cdn-cgi/access/certs";

        if (string.IsNullOrWhiteSpace(a.JwtIssuer))
            a.JwtIssuer = $"https://{team}.cloudflareaccess.com";
    }
}
