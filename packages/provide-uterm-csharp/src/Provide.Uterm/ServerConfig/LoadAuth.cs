//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Tomlyn.Model;

namespace Provide.Uterm.ServerConfig;

/// <summary>Reads the <c>[auth]</c> table of <c>server.toml</c>.</summary>
internal static class AuthLoader
{
    internal static void Apply(AuthConfig a, TomlTable t)
    {
        if (t.TryGetValue("mode", out var m) && m is string ms) a.Mode = ms;
        if (t.TryGetValue("principal_header", out var ph) && ph is string phs) a.PrincipalHeader = phs;
        if (t.TryGetValue("tenant_header", out var tnh) && tnh is string tnhs) a.TenantHeader = tnhs;
        if (t.TryGetValue("role_header", out var rh) && rh is string rhs) a.RoleHeader = rhs;
        if (t.TryGetValue("tenant_cookie", out var tc) && tc is string tcs) a.TenantCookie = tcs;
        if (t.TryGetValue("jwt_issuer", out var ji) && ji is string jis) a.JwtIssuer = jis;
        if (t.TryGetValue("jwt_audience", out var ja) && ja is string jas) a.JwtAudience = jas;
        if (t.TryGetValue("jwt_public_key_pem", out var pem) && pem is string pems) a.JwtPublicKeyPem = pems;
        if (t.TryGetValue("jwt_jwks_url", out var jwks) && jwks is string jwkss) a.JwtJwksUrl = jwkss;
        if (t.TryGetValue("worker_bearer_token", out var wt) && wt is string wts) a.WorkerBearerToken = wts;
        if (t.TryGetValue("api_keys_enabled", out var apiKeysEn) && apiKeysEn is bool apiKeysEnB) a.ApiKeysEnabled = apiKeysEnB;
        if (t.TryGetValue("require_jwt_in_production", out var rjp) && rjp is bool rjpb) a.RequireJwtInProduction = rjpb;
        if (t.TryGetValue("header_mode_acknowledged", out var hma) && hma is bool hmab) a.HeaderModeAcknowledged = hmab;
        if (t.TryGetValue("allow_adhoc_browser_observers", out var aabo) && aabo is bool aabob) a.AllowAdhocBrowserObservers = aabob;
        if (t.TryGetValue("jwt_tenant_claim", out var tcl) && tcl is string tcls) a.JWTTenantClaim = tcls;
        if (t.TryGetValue("clock_skew_seconds", out var cs)) a.ClockSkewSeconds = ConfigLoader.ToInt(cs, a.ClockSkewSeconds);
        if (t.TryGetValue("trusted_proxy_ips", out var tpi) && tpi is TomlArray arr)
        {
            a.TrustedProxyIps = arr.OfType<string>().ToList();
        }

        if (t.TryGetValue("jwt_algorithms", out var algs) && algs is TomlArray aarr)
        {
            a.JwtAlgorithms = aarr.OfType<string>().ToList();
        }

        // The cookie names header/cookie auth actually reads (LocalIdentity), and
        // the JWT claim names that decide roles and scopes. All had properties and
        // readers; none had a way in from a file, so a deployment whose IdP uses
        // "groups" instead of "roles" resolved no roles at all and every operator
        // was silently demoted to viewer.
        if (t.TryGetValue("principal_cookie", out var pc) && pc is string pcs) a.PrincipalCookie = pcs;
        if (t.TryGetValue("role_cookie", out var rc) && rc is string rcs) a.RoleCookie = rcs;
        if (t.TryGetValue("surface_cookie", out var sc) && sc is string scs) a.SurfaceCookie = scs;
        if (t.TryGetValue("token_cookie", out var tokc) && tokc is string tokcs) a.TokenCookie = tokcs;
        if (t.TryGetValue("jwt_roles_claim", out var jrc) && jrc is string jrcs) a.JwtRolesClaim = jrcs;
        if (t.TryGetValue("jwt_scopes_claim", out var jsc) && jsc is string jscs) a.JwtScopesClaim = jscs;
        if (t.TryGetValue("identity_provider", out var ip) && ip is string ips) a.IdentityProvider = ips;
        if (t.TryGetValue("delegate_roles", out var dr) && dr is bool drb) a.DelegateRoles = drb;
        if (t.TryGetValue("webhook_idp_url", out var wiu) && wiu is string wius) a.WebhookIdpUrl = wius;
        if (t.TryGetValue("webhook_idp_secret", out var wis) && wis is string wiss) a.WebhookIdpSecret = wiss;
        if (t.TryGetValue("webhook_idp_timeout_s", out var wit)) a.WebhookIdpTimeoutS = ConfigLoader.ToDouble(wit, a.WebhookIdpTimeoutS);
        if (t.TryGetValue("webhook_idp_on_failure", out var wif) && wif is string wifs) a.WebhookIdpOnFailure = wifs;
        if (t.TryGetValue("webhook_idp_require_signed_response", out var signed) && signed is bool signedB) a.WebhookIdpRequireSignedResponse = signedB;
        if (t.TryGetValue("webhook_idp_require_response_nonce", out var nonce) && nonce is bool nonceB) a.WebhookIdpRequireResponseNonce = nonceB;
        if (t.TryGetValue("webhook_idp_forward_headers", out var wfh) && wfh is TomlArray wfhs) a.WebhookIdpForwardHeaders = wfhs.OfType<string>().ToList();
        if (t.TryGetValue("webhook_idp_forward_cookies", out var wfc) && wfc is TomlArray wfcs) a.WebhookIdpForwardCookies = wfcs.OfType<string>().ToList();
        if (t.TryGetValue("jwt_default_role", out var jdr) && jdr is string jdrs) a.JwtDefaultRole = jdrs;
        if (t.TryGetValue("cf_access_team_domain", out var team) && team is string teams) a.CfAccessTeamDomain = teams;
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
