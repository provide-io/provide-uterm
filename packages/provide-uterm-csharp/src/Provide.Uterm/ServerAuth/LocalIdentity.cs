//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.IdentityModel.Tokens.Jwt;
using System.Security.Claims;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// Standard identity provider covering api_key precedence + header/jwt modes.
/// </summary>
public sealed class LocalIdentityProvider : IAuthenticator
{
    private static readonly Regex TenantPattern = new(@"^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$", RegexOptions.Compiled);
    private const string AdminSessionScopeClaim = "admin_session_scope";
    private static readonly Regex AdminSessionScopePattern = new(@"^[A-Za-z0-9_-]{1,128}\z", RegexOptions.Compiled);
    private readonly AuthConfig _auth;
    private readonly ApiKeyStore? _apiKeys;

    public LocalIdentityProvider(AuthConfig auth, ApiKeyStore? apiKeys = null)
    {
        _auth = auth;
        _apiKeys = apiKeys;
    }

    public Task<Principal> AuthenticateAsync(AuthRequest request, CancellationToken cancellationToken = default)
    {
        _ = cancellationToken;
        var apiKeyPrincipal = PrincipalFromApiKey(request);
        if (apiKeyPrincipal is not null)
        {
            return Task.FromResult(apiKeyPrincipal);
        }

        var mode = _auth.Mode.Trim().ToLowerInvariant();
        if (mode == "header")
        {
            if (_auth.TrustedProxyIps.Count > 0 &&
                !_auth.TrustedProxyIps.Contains(request.SourceIp, StringComparer.Ordinal))
            {
                return Task.FromResult(Principal.Anonymous());
            }

            return Task.FromResult(PrincipalFromHeaderAuth(request));
        }

        if (mode is "jwt" or "dev_token")
        {
            // dev_token is mutated to jwt by SetupDevIdp; if still present, treat as jwt.
            var token = ExtractJwtToken(request);
            if (string.IsNullOrEmpty(token))
            {
                return Task.FromResult(Principal.Anonymous());
            }

            try
            {
                return Task.FromResult(PrincipalFromJwtToken(token));
            }
            catch
            {
                return Task.FromResult(Principal.Anonymous());
            }
        }

        throw new InvalidOperationException($"unknown auth mode: \"{mode}\"");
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
        var tenant = CanonicalTenantId(rawTenant);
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
        if (record is null) return null;
        if (string.IsNullOrWhiteSpace(record.TenantId)) return null;
        var tenant = CanonicalTenantId(record.TenantId);
        if (tenant is null) return null;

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
            return null;
        }

        return new Principal
        {
            SubjectId = "apikey:" + record.KeyId,
            Roles = roles,
            Scopes = scopes,
            TenantId = tenant,
            Claims = new Dictionary<string, object?> { ["key_id"] = record.KeyId, ["key_name"] = record.Name },
        };
    }

    public Principal PrincipalFromJwtToken(string token)
    {
        var handler = new JwtSecurityTokenHandler();
        var hasJwks = !string.IsNullOrWhiteSpace(_auth.JwtJwksUrl);
        var hasPemOrSecret = !string.IsNullOrEmpty(_auth.JwtPublicKeyPem);
        if (!hasJwks && !hasPemOrSecret)
        {
            throw new SecurityTokenException("jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode");
        }

        var parameters = new TokenValidationParameters
        {
            ValidateIssuer = true,
            ValidIssuer = _auth.JwtIssuer,
            ValidateAudience = true,
            ValidAudience = _auth.JwtAudience,
            ValidateIssuerSigningKey = true,
            ValidateLifetime = true,
            ClockSkew = TimeSpan.FromSeconds(Math.Max(0, _auth.ClockSkewSeconds)),
            ValidAlgorithms = _auth.JwtAlgorithms,
            // JWKS first (production CF Access), else RSA public PEM, else HS* shared secret.
            IssuerSigningKeyResolver = (_, _, kid, _) => ResolveSigningKeys(kid),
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
        var tenant = CanonicalTenantId(rawTenant);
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
            if (issued.IssuedAt > DateTime.UtcNow + parameters.ClockSkew)
            {
                throw new SecurityTokenException("iat claim is in the future");
            }

            claims["iat"] = (double)new DateTimeOffset(DateTime.SpecifyKind(issued.IssuedAt, DateTimeKind.Utc)).ToUnixTimeSeconds();
        }

        return new Principal
        {
            SubjectId = subject,
            Roles = RolesFromClaimList(roles),
            Scopes = scopes,
            TenantId = tenant,
            Claims = claims,
            AdminSessionScope = AdminSessionScope(issued),
        };
    }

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
    /// Resolve issuer signing keys: JWKS URL takes precedence, else PEM → RSA public key,
    /// else non-PEM <see cref="AuthConfig.JwtPublicKeyPem"/> as HS* shared secret (DevIdp).
    /// </summary>
    private IEnumerable<SecurityKey> ResolveSigningKeys(string? kid)
    {
        if (!string.IsNullOrWhiteSpace(_auth.JwtJwksUrl))
        {
            return new SecurityKey[] { Jwks.ResolveKey(_auth.JwtJwksUrl, kid) };
        }

        // PrincipalFromJwtToken refused a config with neither, so without a
        // JWKS URL the PEM/secret is present.
        var material = _auth.JwtPublicKeyPem!;

        if (LooksLikePem(material))
        {
            return new SecurityKey[] { CreateRsaKeyFromPem(material) };
        }

        return new SecurityKey[] { new SymmetricSecurityKey(Encoding.UTF8.GetBytes(material)) };
    }

    private static bool LooksLikePem(string material) =>
        material.Contains("-----BEGIN ", StringComparison.Ordinal);

    private static RsaSecurityKey CreateRsaKeyFromPem(string pem)
    {
        var rsa = RSA.Create();
        try
        {
            rsa.ImportFromPem(pem);
            return new RsaSecurityKey(rsa);
        }
        catch (Exception ex)
        {
            rsa.Dispose();
            throw new SecurityTokenException("failed to parse jwt_public_key_pem as RSA public key", ex);
        }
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

    private static string? CanonicalTenantId(string? tenant)
    {
        var value = tenant?.Trim();
        if (string.IsNullOrEmpty(value))
        {
            return null;
        }

        if (!TenantPattern.IsMatch(value))
        {
            return null;
        }

        return value;
    }
}
