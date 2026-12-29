//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"regexp"
	"strconv"
	"strings"
	"time"

	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// rolesSplit mirrors Python's re.split(r"[,\s]+", raw) for a string roles claim.
var rolesSplit = regexp.MustCompile(`[,\s]+`)

const adminSessionScopeClaim = "admin_session_scope"

var adminSessionScope = regexp.MustCompile(`^[A-Za-z0-9_-]{1,128}$`)

// LocalIdentityProvider ports auth.LocalIdentityProvider — the standard RBAC
// IdentityProvider covering the api_key, header and jwt auth modes.
type LocalIdentityProvider struct {
	Auth        *serverconfig.AuthConfig
	APIKeyStore *ApiKeyStore
	// Audit, when set, is told of each caller that was let in, and of each whose
	// credentials were refused. principal is a name within tenant.
	Audit  func(action, principal string, tenant *string, detail map[string]any)
	logger *slog.Logger
	// now is the clock tokens are dated by.
	now func() time.Time
	// published are the keys at auth.jwt_jwks_url, nil without one.
	published *keySet
}

// NewLocalIdentityProvider builds a provider over auth and an optional key store.
// guard rules on where the key set is fetched from; nil is one with the defaults.
func NewLocalIdentityProvider(auth *serverconfig.AuthConfig, store *ApiKeyStore, guard *egress.Guard) *LocalIdentityProvider {
	p := &LocalIdentityProvider{
		Auth:        auth,
		APIKeyStore: store,
		logger:      diagnostics.GetLogger(context.Background(), "provide.uterm.server.auth"),
		now:         time.Now,
	}
	if url := value(auth.JWTJWKSURL); strings.TrimSpace(url) != "" {
		p.published = newKeySet(url, guard, func() time.Time { return p.now() })
	}
	return p
}

// Authenticate ports resolve_principal_sync: API-key auth takes precedence,
// then the configured mode (header / jwt) resolves the principal. Unknown modes,
// which no server starts with, return an error; unauthenticated requests return
// the anonymous principal.
func (p *LocalIdentityProvider) Authenticate(_ context.Context, req *Request) (*Principal, error) {
	if apiKeyPrincipal := p.PrincipalFromAPIKey(req); apiKeyPrincipal != nil {
		return apiKeyPrincipal, nil
	}

	mode := strings.ToLower(strings.TrimSpace(p.Auth.Mode))
	if mode == "header" {
		trusted := p.Auth.TrustedProxyIPs
		if len(trusted) > 0 && !containsStr(trusted, req.SourceIP) {
			p.logger.Warn("header_auth_rejected_untrusted_source",
				"source", req.SourceIP, "trusted", sortedCopy(trusted))
			p.audit("auth.failure", "", nil, map[string]any{"method": "header", "reason": "untrusted_source", "source_ip": req.SourceIP})
			return AnonymousPrincipal(), nil
		}
		return p.PrincipalFromHeaderAuth(req), nil
	}
	if mode == "api_key" || mode == "webhook" {
		return AnonymousPrincipal(), nil // an API key would have been found above
	}
	if mode != "jwt" {
		return nil, fmt.Errorf("unknown auth mode: %q", mode)
	}

	token := p.extractJWTToken(req)
	if token == "" {
		return AnonymousPrincipal(), nil
	}
	principal, err := p.PrincipalFromJWTToken(token)
	if err != nil {
		p.logger.Warn("jwt_auth_failed", "error", err)
		p.audit("auth.failure", "", nil, map[string]any{"error": err.Error()})
		return AnonymousPrincipal(), nil
	}
	p.audit("auth.success", principal.SubjectID, principal.TenantID, nil)
	return principal, nil
}

func (p *LocalIdentityProvider) audit(action, principal string, tenant *string, detail map[string]any) {
	if p.Audit != nil {
		p.Audit(action, principal, tenant, detail)
	}
}

// refusedKey audits an API key that is known and still lets nobody in.
func (p *LocalIdentityProvider) refusedKey(record *ApiKey, reason string) {
	p.audit("auth.failure", "", nil, map[string]any{"method": "api_key", "key_id": record.KeyID, "reason": reason})
}

// extractJWTToken resolves JWT material for jwt mode. Order (first wins):
//  1. Authorization: Bearer
//  2. CF-Access-JWT-Assertion header (Cloudflare Access edge assertion)
//  3. CF_Authorization cookie (Access browser session)
//  4. Auth.TokenCookie (app token cookie, default uterm_token)
//
// Cf-Access-Authenticated-User-Email is intentionally NOT consulted — it is
// client-forgeable without Access in front and must never mint identity.
func (p *LocalIdentityProvider) extractJWTToken(req *Request) string {
	if token := ExtractBearerToken(req); token != "" {
		return token
	}
	if token := strings.TrimSpace(req.Header("CF-Access-JWT-Assertion")); token != "" {
		return token
	}
	if token := req.Cookie("CF_Authorization"); token != "" {
		return token
	}
	if p.Auth != nil {
		if token := req.Cookie(p.Auth.TokenCookie); token != "" {
			return token
		}
	}
	return ""
}

// ExtractBearerToken ports auth.extract_bearer_token: parse "Bearer <token>"
// from the Authorization header, splitting on a single ASCII space.
func ExtractBearerToken(req *Request) string {
	authorization := strings.TrimSpace(req.Header("authorization"))
	if authorization == "" {
		return ""
	}
	parts := strings.SplitN(authorization, " ", 2)
	if len(parts) != 2 {
		return ""
	}
	if strings.ToLower(parts[0]) != "bearer" {
		return ""
	}
	return strings.TrimSpace(parts[1])
}

var percentPair = regexp.MustCompile("%[0-9A-Fa-f]{2}")

// percentDecoded is text without its percent-encoding; a percent sign that begins none
// stays. A page encodes the name that it leaves in the principal cookie.
func percentDecoded(text string) string {
	return strings.ToValidUTF8(percentPair.ReplaceAllStringFunc(text, func(pair string) string {
		char, _ := strconv.ParseUint(pair[1:], 16, 8)
		return string([]byte{byte(char)})
	}), "\ufffd")
}

// PrincipalFromHeaderAuth ports _principal_from_header_auth.
func (p *LocalIdentityProvider) PrincipalFromHeaderAuth(req *Request) *Principal {
	if req.HasHeader(p.Auth.PrincipalHeader) || req.HasHeader(p.Auth.RoleHeader) || req.HasHeader(p.Auth.TenantHeader) {
		// The proxy has spoken for this caller. Cookies are the caller's own
		// claim, so what the proxy left out stays absent.
		req = &Request{Headers: req.Headers}
	}
	principal := firstNonEmpty(req.Header(p.Auth.PrincipalHeader), percentDecoded(req.Cookie(p.Auth.PrincipalCookie)), "anonymous")
	roleRaw := firstNonEmpty(req.Header(p.Auth.RoleHeader), req.Cookie(p.Auth.RoleCookie), "")
	rawTenant := firstNonEmpty(req.Header(p.Auth.TenantHeader), req.Cookie(p.Auth.TenantCookie))
	tenant := identity.CanonicalTenant(rawTenant)
	if strings.TrimSpace(rawTenant) != "" && tenant == nil {
		// A supplied-but-invalid tenant fails closed to anonymous.
		return AnonymousPrincipal()
	}
	return &Principal{
		SubjectID: principal,
		TenantID:  tenant,
		Roles:     FilterKnownRoles([]string{roleRaw}),
		Scopes:    NewSet(),
		Claims:    map[string]any{},
	}
}

// PrincipalFromAPIKey ports _principal_from_api_key including the explicit
// scope→role mapping (unknown/empty scopes reject the key outright).
func (p *LocalIdentityProvider) PrincipalFromAPIKey(req *Request) *Principal {
	if !p.Auth.APIKeysEnabled {
		return nil
	}
	rawKey := strings.TrimSpace(req.Header("x-api-key"))
	if rawKey == "" {
		return nil
	}
	if p.APIKeyStore == nil { // pragma: allowlist secret
		return nil
	}
	record := p.APIKeyStore.Validate(rawKey)
	if record == nil {
		p.logger.Warn("api_key_auth_failed", "key_id", "unknown")
		p.audit("auth.failure", "", nil, map[string]any{"method": "api_key"})
		return nil
	}
	tenant := identity.CanonicalTenant(record.TenantID)
	if tenant == nil {
		p.logger.Warn("api_key_auth_failed", "key_id", record.KeyID, "reason", "missing_or_invalid_tenant")
		p.refusedKey(record, "missing_or_invalid_tenant")
		return nil
	}
	var roles, scopes Set
	switch {
	case record.Scopes.Has("admin"):
		roles, scopes = NewSet("admin"), NewSet("*")
	case record.Scopes.Has("operator"):
		roles, scopes = NewSet("operator"), NewSet("*")
	case record.Scopes.Has("viewer"):
		roles, scopes = NewSet("viewer"), NewSet("*")
	default:
		p.logger.Warn("api_key_auth_failed", "key_id", record.KeyID,
			"reason", "unrecognized_or_empty_scope", "scopes", record.Scopes.Sorted())
		p.refusedKey(record, "unrecognized_or_empty_scope")
		return nil
	}
	p.audit("auth.success", record.KeyID, tenant, map[string]any{"method": "api_key"})
	return &Principal{
		SubjectID: "apikey:" + record.KeyID,
		TenantID:  tenant,
		Roles:     roles,
		Scopes:    scopes,
		Claims:    map[string]any{"key_id": record.KeyID, "key_name": record.Name},
	}
}

// PrincipalFromJWTToken ports _principal_from_jwt_token: validate signature,
// issuer, audience, expiry (with clock skew), require sub+exp, and build the
// principal from the claims.
func (p *LocalIdentityProvider) PrincipalFromJWTToken(token string) (*Principal, error) {
	skew := p.Auth.ClockSkewSeconds
	if skew < 0 {
		skew = 0
	}
	parser := jwt.NewParser(
		jwt.WithValidMethods(p.Auth.JWTAlgorithms),
		jwt.WithIssuer(p.Auth.JWTIssuer),
		jwt.WithAudience(p.Auth.JWTAudience),
		jwt.WithLeeway(time.Duration(skew)*time.Second),
		jwt.WithExpirationRequired(),
		// An iat in the future (beyond the skew) would make a share token immune
		// to every viewer-revocation cutoff; PyJWT refuses it, and so does this.
		jwt.WithIssuedAt(),
		jwt.WithTimeFunc(p.now),
	)
	parts := strings.SplitN(token, ".", 3) // the header, the claims, the signature
	for _, part := range parts[:len(parts)-1] {
		// What is no base64 is left to the parser to refuse.
		if text, _ := base64.RawURLEncoding.DecodeString(part); !boundedjson.Within(text, boundedjson.MaxDepth) {
			return nil, boundedjson.ErrTooDeep
		}
	}
	var dated datedClaims
	if _, err := parser.ParseWithClaims(token, &dated, p.jwtKeyFunc); err != nil {
		return nil, err
	}
	claims := dated.MapClaims
	subject := strings.TrimSpace(asStr(claims["sub"]))
	if subject == "" {
		return nil, errors.New("sub claim is required")
	}
	rawTenant := strings.TrimSpace(asStr(claim(claims, p.Auth.JWTTenantClaim)))
	tenant := identity.CanonicalTenant(rawTenant)
	if rawTenant != "" && tenant == nil {
		return nil, errors.New("invalid tenant_id claim")
	}
	sessionScope, err := adminSessionScopeFromClaims(claims)
	if err != nil {
		return nil, err
	}
	return &Principal{
		SubjectID:         subject,
		TenantID:          tenant,
		Roles:             p.rolesFromClaims(claims),
		Scopes:            p.scopesFromClaims(claims),
		Claims:            map[string]any(claims),
		AdminSessionScope: sessionScope,
		SignedInUntil:     signedInUntil(claims, skew),
	}, nil
}

// noEndInSight is the latest end of a sign-in: a time as far off is never, and no two
// languages agree on what comes after it.
const noEndInSight = 1 << 53

// datedClaims are claims whose exp is read as whole seconds, however large it is.
type datedClaims struct{ jwt.MapClaims }

func (c *datedClaims) UnmarshalJSON(text []byte) error { return json.Unmarshal(text, &c.MapClaims) }

// GetExpirationTime is exp for whoever validates the claims.
func (c *datedClaims) GetExpirationTime() (*jwt.NumericDate, error) {
	if _, dated := c.MapClaims["exp"].(float64); dated {
		return jwt.NewNumericDate(time.Unix(int64(expiry(c.MapClaims)), 0)), nil
	}
	return c.MapClaims.GetExpirationTime()
}

// expiry is the exp of claims in which it is a number, in whole seconds.
func expiry(claims jwt.MapClaims) float64 {
	expires, _ := claims["exp"].(float64)
	return min(max(math.Trunc(expires), 0), noEndInSight)
}

// signedInUntil is when a token with those claims is taken no more.
func signedInUntil(claims jwt.MapClaims, skewS int) *float64 {
	return new(min(expiry(claims)+float64(skewS), noEndInSight))
}

// adminSessionScopeFromClaims ports _admin_session_scope_from_claims. A token
// without the claim is unscoped. One whose claim cannot be read is refused: the
// issuer meant to confine it, so "unscoped" would be the widest possible
// reading of a token that asked for the narrowest.
func adminSessionScopeFromClaims(claims jwt.MapClaims) (*string, error) {
	raw, present := claims[adminSessionScopeClaim]
	if !present {
		return nil, nil
	}
	text, _ := raw.(string)
	text = strings.TrimSpace(text)
	if !adminSessionScope.MatchString(text) {
		return nil, fmt.Errorf("invalid %s claim", adminSessionScopeClaim)
	}
	return &text, nil
}

// jwtKeyFunc ports _resolve_jwt_key: JWKS URL takes precedence, else the
// configured key, which must be of the kind that the token's algorithm is for.
func (p *LocalIdentityProvider) jwtKeyFunc(token *jwt.Token) (any, error) {
	if p.published != nil {
		kid, _ := token.Header["kid"].(string)
		return p.published.key(kid)
	}
	if !isBlank(p.Auth.JWTPublicKeyPEM) {
		if strings.HasPrefix(token.Method.Alg(), "HS") {
			return hmacSecret(*p.Auth.JWTPublicKeyPEM)
		}
		return publicKey(*p.Auth.JWTPublicKeyPEM)
	}
	return nil, errors.New("jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode")
}

// claim is the claim of that name, which may be the path to one below others, as
// "custom.roles": Cloudflare Access puts what an identity provider says below
// "custom". A name may have dots of its own, as that of "https://example.com/roles": a
// claim whose name is all that is left of the path comes first.
func claim(claims map[string]any, name string) any {
	if found, there := claims[name]; there {
		return found
	}
	first, below, dotted := strings.Cut(name, ".")
	if further, isObject := claims[first].(map[string]any); dotted && isObject {
		return claim(further, below)
	}
	return nil
}

func (p *LocalIdentityProvider) rolesFromClaims(claims jwt.MapClaims) Set {
	raw := claim(claims, p.Auth.JWTRolesClaim)
	var pieces []string
	switch v := raw.(type) {
	case string:
		for _, part := range rolesSplit.Split(v, -1) {
			if strings.TrimSpace(part) != "" {
				pieces = append(pieces, strings.ToLower(strings.TrimSpace(part)))
			}
		}
	case []any:
		for _, part := range v {
			s := strings.TrimSpace(asStr(part))
			if s != "" {
				pieces = append(pieces, strings.ToLower(s))
			}
		}
	}
	// Prefer claim roles when any known role is present. When the claim is
	// empty or only unknown values (typical Cloudflare Access JWTs have no
	// roles claim), apply JwtDefaultRole if configured, else FilterKnownRoles
	// falls back to viewer.
	known := NewSet()
	for _, r := range pieces {
		if knownRoles.Has(r) {
			known[r] = struct{}{}
		}
	}
	if len(known) > 0 {
		return known
	}
	if p.Auth != nil {
		if dr := strings.TrimSpace(p.Auth.JwtDefaultRole); dr != "" {
			return FilterKnownRoles([]string{dr})
		}
	}
	return FilterKnownRoles(pieces)
}

func (p *LocalIdentityProvider) scopesFromClaims(claims jwt.MapClaims) Set {
	raw := claim(claims, p.Auth.JWTScopesClaim)
	out := NewSet()
	switch v := raw.(type) {
	case string:
		for _, part := range strings.Fields(v) {
			if strings.TrimSpace(part) != "" {
				out[strings.TrimSpace(part)] = struct{}{}
			}
		}
	case []any:
		for _, part := range v {
			s := strings.TrimSpace(asStr(part))
			if s != "" {
				out[s] = struct{}{}
			}
		}
	}
	return out
}

func firstNonEmpty(vals ...string) string {
	for _, v := range vals {
		if v != "" {
			return v
		}
	}
	return ""
}

func containsStr(list []string, target string) bool {
	for _, v := range list {
		if v == target {
			return true
		}
	}
	return false
}

func sortedCopy(list []string) []string {
	out := append([]string(nil), list...)
	for i := 1; i < len(out); i++ {
		for j := i; j > 0 && out[j-1] > out[j]; j-- {
			out[j-1], out[j] = out[j], out[j-1]
		}
	}
	return out
}

func asStr(v any) string {
	switch t := v.(type) {
	case nil:
		return ""
	case string:
		return t
	default:
		return fmt.Sprintf("%v", t)
	}
}
