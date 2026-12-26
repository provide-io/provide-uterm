//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.IdentityModel.Tokens.Jwt;
using System.Security.Claims;
using System.Text.RegularExpressions;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Audit;
using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// Standard identity provider covering api_key precedence + header/jwt modes.
/// </summary>
public sealed class LocalIdentityProvider : IAuthenticator
{
    private const string AdminSessionScopeClaim = "admin_session_scope";
    private static readonly Regex AdminSessionScopePattern = new(@"^[A-Za-z0-9_-]{1,128}\z", RegexOptions.Compiled);
    private readonly AuthConfig _auth;
    private readonly ApiKeyStore? _apiKeys;

    /// <summary>The time a token is judged at (test hook).</summary>
    internal Func<DateTime> UtcNow { get; init; } = () => DateTime.UtcNow;

    /// <summary>Where the keys of <c>auth.jwt_jwks_url</c> come from, or null without one.</summary>
    internal JwksClient? Jwks { get; init; }

    /// <summary>Hears of every token that was refused, and why.</summary>
    public Action<string> OnFailure { get; init; } = _ => { };

    /// <summary>Records who came in and who did not.</summary>
    public AuditTrail Audit { get; init; } = new();

    /// <param name="egressProxy">What the issuer's keys are fetched through, if anything.</param>
    public LocalIdentityProvider(AuthConfig auth, ApiKeyStore? apiKeys = null, EgressProxy? egressProxy = null)
    {
        _auth = auth;
        _apiKeys = apiKeys;
        Jwks = string.IsNullOrWhiteSpace(auth.JwtJwksUrl) ? null : new JwksClient(auth.JwtJwksUrl, egressProxy);
    }

    public async Task<Principal> AuthenticateAsync(AuthRequest request, CancellationToken cancellationToken = default)
    {
        var apiKeyPrincipal = PrincipalFromApiKey(request);
        if (apiKeyPrincipal is not null)
        {
            return apiKeyPrincipal;
        }

        var mode = _auth.Mode.Trim().ToLowerInvariant();
        if (mode == "header")
        {
            if (_auth.TrustedProxyIps.Count > 0 &&
                !_auth.TrustedProxyIps.Contains(request.SourceIp, StringComparer.Ordinal))
            {
                OnFailure($"header_auth_rejected_untrusted_source source={request.SourceIp}");
                Audit.Record("auth.failure", detail: new Dictionary<string, object?>
                {
                    ["method"] = "header", ["reason"] = "untrusted_source", ["source_ip"] = request.SourceIp,
                });
                return Principal.Anonymous();
            }

            return PrincipalFromHeaderAuth(request);
        }

        if (mode is "jwt" or "dev_token")
        {
            // dev_token is mutated to jwt by SetupDevIdp; if still present, treat as jwt.
            var token = ExtractJwtToken(request);
            if (string.IsNullOrEmpty(token))
            {
                return Principal.Anonymous();
            }

            try
            {
                var principal = await PrincipalFromJwtTokenAsync(token, cancellationToken).ConfigureAwait(false);
                Audit.Record("auth.success", principal.SubjectId, tenantId: principal.TenantId);
                return principal;
            }
            catch (Exception ex)
            {
                // The type says enough of the token, whose own words are the caller's.
                var error = ex.GetType() == typeof(SecurityTokenException) ? ex.Message : ex.GetType().Name;
                OnFailure($"jwt_auth_failed error={error}");
                Audit.Record("auth.failure", detail: new Dictionary<string, object?> { ["error"] = error });
                return Principal.Anonymous();
            }
        }

        return mode is "api_key" or "webhook"
            ? Principal.Anonymous() // an API key would have been found above
            : throw new InvalidOperationException($"unknown auth mode: \"{mode}\"");
    }

    /// <summary>
    /// Resolve JWT material for jwt mode. Order (first wins):
    /// 1. Authorization: Bearer
    /// 2. CF-Access-JWT-Assertion header (Cloudflare Access edge assertion)
    /// 3. CF_Authorization cookie (Access browser session)
    /// 4. Auth.TokenCookie (app token cookie, default uterm_token)
    ///
    /// Cf-Access-Authenticated-User-Email is intentionally NOT consulted — it is
    /// client-forgeable without Access in front and must never mint identity.
    /// </summary>
    public string ExtractJwtToken(AuthRequest req)
    {
        var bearer = ExtractBearerToken(req);
        if (bearer.Length > 0) return bearer;

        var cfAssertion = req.Header("CF-Access-JWT-Assertion").Trim();
        if (cfAssertion.Length > 0) return cfAssertion;

        var cfCookie = req.Cookie("CF_Authorization");
        if (cfCookie.Length > 0) return cfCookie;

        return req.Cookie(_auth.TokenCookie);
    }

    public static string ExtractBearerToken(AuthRequest req)
    {
        var authorization = req.Header("authorization").Trim();
        if (authorization.Length == 0) return "";
        var parts = authorization.Split(' ', 2, StringSplitOptions.None);
        if (parts.Length != 2) return "";
        if (!parts[0].Equals("Bearer", StringComparison.OrdinalIgnoreCase)) return "";
        return parts[1].Trim();
    }

    public Principal PrincipalFromHeaderAuth(AuthRequest req)
    {
        // Any identity header, an empty one included, means the proxy has spoken
        // for this caller. Cookies are the caller's own claim, so what the proxy
        // left out stays absent.
        string[] identityHeaders = [_auth.PrincipalHeader, _auth.RoleHeader, _auth.TenantHeader];
        var proxied = identityHeaders.Any(req.Headers.ContainsKey);
        string Claim(string header, string cookie) => FirstNonEmpty(req.Header(header), proxied ? "" : req.Cookie(cookie));

        var principal = FirstNonEmpty(Claim(_auth.PrincipalHeader, _auth.PrincipalCookie), "anonymous");
        var roleRaw = Claim(_auth.RoleHeader, _auth.RoleCookie);
        var rawTenant = Claim(_auth.TenantHeader, _auth.TenantCookie);
        var tenant = TenantIds.Canonical(rawTenant);
        if (!string.IsNullOrWhiteSpace(rawTenant) && tenant is null)
        {
            return Principal.Anonymous();
        }

        return new Principal
        {
            SubjectId = principal,
            Roles = AuthRoles.FilterKnownRoles(new[] { roleRaw }),
            Scopes = new StringSet(),
            TenantId = tenant,
        };
    }

    public Principal? PrincipalFromApiKey(AuthRequest req)
    {
        if (!_auth.ApiKeysEnabled || _apiKeys is null) return null;
        var rawKey = req.Header("x-api-key").Trim();
        if (rawKey.Length == 0) return null;
        var record = _apiKeys.Validate(rawKey);
        if (record is null) return RefusedKey(null, null);
        var tenant = string.IsNullOrWhiteSpace(record.TenantId) ? null : TenantIds.Canonical(record.TenantId);
        if (tenant is null) return RefusedKey(record.KeyId, "missing_or_invalid_tenant");

        StringSet roles;
        StringSet scopes;
        if (record.Scopes.Has("admin"))
        {
            roles = StringSet.Of("admin");
            scopes = StringSet.Of("*");
        }
        else if (record.Scopes.Has("operator"))
        {
            roles = StringSet.Of("operator");
            scopes = StringSet.Of("*");
        }
        else if (record.Scopes.Has("viewer"))
        {
            roles = StringSet.Of("viewer");
            scopes = StringSet.Of("*");
        }
        else
        {
            return RefusedKey(record.KeyId, "unrecognized_or_empty_scope");
        }

        Audit.Record(
            "auth.success", record.KeyId, detail: new Dictionary<string, object?> { ["method"] = "api_key" }, tenantId: tenant);
        return new Principal
        {
            SubjectId = "apikey:" + record.KeyId,
            Roles = roles,
            Scopes = scopes,
            TenantId = tenant,
            Claims = new Dictionary<string, object?> { ["key_id"] = record.KeyId, ["key_name"] = record.Name },
        };
    }

    /// <summary>Say of a key that it was refused: one that nobody issued has neither an id nor a reason.</summary>
    private Principal? RefusedKey(string? keyId, string? reason)
    {
        var detail = new Dictionary<string, object?> { ["method"] = "api_key" };
        if (keyId is not null) (detail["key_id"], detail["reason"]) = (keyId, reason);
        OnFailure($"api_key_auth_failed key_id={keyId ?? "unknown"} reason={reason ?? "unknown"}");
        Audit.Record("auth.failure", detail: detail);
        return null;
    }

    public async Task<Principal> PrincipalFromJwtTokenAsync(string token, CancellationToken cancellationToken = default)
    {
        var handler = new JwtSecurityTokenHandler();
        if (Jwks is null && StartupAuth.IsBlank(_auth.JwtPublicKeyPem))
        {
            throw new SecurityTokenException("jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode");
        }

        // The issuer's published keys first (Cloudflare Access), else the public key or the shared secret.
        var key = Jwks is null
            ? JwtKeys.FromText(_auth.JwtPublicKeyPem!)
            : await Jwks.KeyAsync(handler.ReadJwtToken(token).Header.Kid ?? "", cancellationToken).ConfigureAwait(false);
        var now = UtcNow();
        var skew = TimeSpan.FromSeconds(Math.Max(0, _auth.ClockSkewSeconds));
        var parameters = new TokenValidationParameters
        {
            ValidateIssuer = true,
            ValidIssuer = _auth.JwtIssuer,
            ValidateAudience = true,
            ValidAudience = _auth.JwtAudience,
            ValidateIssuerSigningKey = true,
            LifetimeValidator = (from, until, _, _) => until is not null && until > now - skew && !(from > now + skew),
            ValidAlgorithms = _auth.JwtAlgorithms,
            IssuerSigningKeyResolver = (_, _, _, _) => [key],
        };

        var principal = handler.ValidateToken(token, parameters, out var validatedToken);
        var subject = principal.FindFirst("sub")?.Value
                      ?? principal.FindFirst(ClaimTypes.NameIdentifier)?.Value
                      ?? "";
        subject = subject.Trim();
        if (subject.Length == 0)
        {
            throw new SecurityTokenException("sub claim is required");
        }

        var rawTenant = principal.FindFirst(_auth.JWTTenantClaim)?.Value?.Trim();
        if (rawTenant is null
            && validatedToken is JwtSecurityToken decodedJwt
            && decodedJwt.Payload.TryGetValue(_auth.JWTTenantClaim, out var fromPayload)
            && fromPayload is not null)
        {
            rawTenant = fromPayload.ToString();
        }
        var tenant = TenantIds.Canonical(rawTenant);
        if (!string.IsNullOrWhiteSpace(rawTenant) && tenant is null)
        {
            throw new SecurityTokenException("invalid tenant_id claim");
        }

        var roles = new List<string>();
        foreach (var c in principal.FindAll(_auth.JwtRolesClaim).Concat(principal.FindAll(ClaimTypes.Role)))
        {
            foreach (var part in c.Value.Split(new[] { ',', ' ' }, StringSplitOptions.RemoveEmptyEntries))
            {
                roles.Add(part);
            }
        }

        var scopes = new StringSet();
        foreach (var c in principal.FindAll(_auth.JwtScopesClaim))
        {
            foreach (var part in c.Value.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries))
            {
                scopes.Add(part);
            }
        }

        // iat travels with the principal so a share viewer's token can be judged
        // against a revocation cutoff (AuthorizationService.ShareViewerRevoked).
        var claims = new Dictionary<string, object?>();
        var issued = (JwtSecurityToken)validatedToken;
        if (issued.IssuedAt != DateTime.MinValue)
        {
            // An iat in the future (beyond the skew) would make a share token
            // immune to every viewer-revocation cutoff; PyJWT refuses it, so does this.
            if (issued.IssuedAt > now + skew)
            {
                throw new SecurityTokenException("iat claim is in the future");
            }

            claims["iat"] = (double)new DateTimeOffset(DateTime.SpecifyKind(issued.IssuedAt, DateTimeKind.Utc)).ToUnixTimeSeconds();
        }

        claims["iss"] = issued.Issuer;

        return new Principal
        {
            SubjectId = subject,
            Roles = RolesFromClaimList(roles),
            Scopes = scopes,
            TenantId = tenant,
            Claims = claims,
            AdminSessionScope = AdminSessionScope(issued),
            SignedInUntil = SignInEnd(issued, skew),
        };
    }

    /// <summary>When the token is taken no more, to the second. What is further off than a double counts seconds is never.</summary>
    private static double SignInEnd(JwtSecurityToken token, TimeSpan skew)
    {
        using var payload = JsonDocument.Parse(Base64UrlEncoder.DecodeBytes(token.RawPayload));
        return Math.Min(Math.Truncate(payload.RootElement.GetProperty("exp").GetDouble()) + skew.TotalSeconds, NoEndInSight);
    }

    private const double NoEndInSight = 1L << 53;

    /// <summary>
    /// The one session the token's admin role is confined to, or null for a token
    /// without the claim. A claim that is present but unreadable refuses the
    /// token: the issuer meant to confine it, so "unscoped" would be the widest
    /// reading of a token that asked for the narrowest.
    /// </summary>
    private static string? AdminSessionScope(JwtSecurityToken token)
    {
        // Read from the payload as sent: the handler's claims have lost the JSON
        // type, and with it the difference between null, 42 and "42".
        using var payload = JsonDocument.Parse(Base64UrlEncoder.DecodeBytes(token.RawPayload));
        if (!payload.RootElement.TryGetProperty(AdminSessionScopeClaim, out var claim))
        {
            return null;
        }

        var scope = claim.ValueKind == JsonValueKind.String ? PyText.PyStrip(claim.GetString()!) : "";
        return AdminSessionScopePattern.IsMatch(scope)
            ? scope
            : throw new SecurityTokenException($"invalid {AdminSessionScopeClaim} claim");
    }

    /// <summary>
    /// Prefer claim roles when any known role is present. When the claim is empty or
    /// only unknown values (typical Cloudflare Access JWTs have no roles claim), apply
    /// <see cref="AuthConfig.JwtDefaultRole"/> if configured, else viewer fallback.
    /// </summary>
    internal StringSet RolesFromClaimList(IEnumerable<string> roles)
    {
        var known = new StringSet();
        foreach (var role in roles)
        {
            var r = role.Trim().ToLowerInvariant();
            if (r.Length == 0) continue;
            if (AuthRoles.KnownRoles.Has(r)) known.Add(r);
        }

        if (known.Count > 0) return known;

        var dr = (_auth.JwtDefaultRole ?? "").Trim();
        if (dr.Length > 0)
        {
            return AuthRoles.FilterKnownRoles(new[] { dr });
        }

        return AuthRoles.FilterKnownRoles(Array.Empty<string>());
    }

    private static string FirstNonEmpty(params string[] values)
    {
        foreach (var v in values)
        {
            if (!string.IsNullOrWhiteSpace(v)) return v.Trim();
        }

        return "";
    }
}
