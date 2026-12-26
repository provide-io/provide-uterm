//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package serverauth is a Go port of the provide-uterm server authentication
// and authorization layer (auth.py, auth_roles.py, auth_webhook.py,
// api_keys.py, authorization.py, dev_idp.py, security.py, webhook_signing.py,
// and the auth-facing egress SSRF guard).
//
// Every auth mode is exposed as an Authenticator with a common
// Authenticate(ctx, *Request) (*Principal, error) signature:
//
//   - dev_token: SetupDevIDP mints an HS256 JWT and mutates the AuthConfig to
//     jwt mode; the jwt path then validates it (dev_idp.py + auth.py).
//   - jwt: production JWT validation via golang-jwt/jwt/v5.
//   - header: proxy-stripped-header identity gated by the loopback-bind /
//     trusted_proxy_ips allowlist (fail-closed).
//   - api_key: X-API-Key lookup against an ApiKeyStore.
//   - webhook: delegated-IDP HTTP flow with HMAC request signing, response
//     signature + replay + nonce verification, fail-closed on failure.
//
// Signatures (webhook_signing.py) and token claims (dev_idp.py) are byte-for-
// byte compatible with the Python server so the frontend / Durable Object and
// the Python server interoperate with the Go implementation.
package serverauth

import (
	"context"
	"encoding/json"
	"sort"
	"strings"
)

// Set is an unordered string set, the Go analogue of Python's frozenset used
// for a Principal's roles and scopes.
type Set map[string]struct{}

// Flags is s as the hub's principals hold their roles.
func (s Set) Flags() map[string]bool {
	flags := make(map[string]bool, len(s))
	for item := range s {
		flags[item] = true
	}
	return flags
}

// NewSet builds a Set from the given items.
func NewSet(items ...string) Set {
	s := make(Set, len(items))
	for _, it := range items {
		s[it] = struct{}{}
	}
	return s
}

// Has reports membership.
func (s Set) Has(item string) bool {
	_, ok := s[item]
	return ok
}

// Sorted returns the members in sorted order (deterministic logging/output).
func (s Set) Sorted() []string {
	out := make([]string, 0, len(s))
	for k := range s {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

// Principal ports bridge.identity.Principal — a resolved browser or API
// principal.
type Principal struct {
	SubjectID string
	// TenantID is the multi-tenancy scope resolved from the authenticated
	// identity (header, JWT claim, or API-key record). Nil means no tenant
	// (anonymous, or an identity that carried no valid tenant). It is NEVER
	// taken from client-supplied request bodies.
	TenantID    *string
	Roles       Set
	Scopes      Set
	Claims      map[string]any
	DisplayName *string
	// AdminSessionScope confines an admin role to a single session id. Nil means a
	// global admin.
	AdminSessionScope *string
	// TunnelShare marks the principal a tunnel share cookie resolves to. Tunnel
	// shares are revoked by token rotation, so the share-viewer cutoff (for
	// embedder-minted share JWTs) never applies to them.
	TunnelShare bool
	// Link is the principal of the tunnel link the caller holds besides, for the
	// session that the request is about. It is good for the terminal: reading it
	// and, for a control link, driving it. Everything else is judged by who the
	// caller is, so whatever does not ask about a link does not honour one.
	Link *Principal
	// Gateway is the SSH gateway that they came through, "" for everybody else. What it
	// opened is good for the one session it names.
	Gateway string
	// LinkHash is what the token of a link hashes to, "" for whoever is none: it tells the
	// link from another one, and from the one that took its place.
	LinkHash string
	// SignedInUntil is when the sign-in runs out that this came with, in seconds since
	// 1970, and opens nothing more; nil where the server does not know of an end.
	SignedInUntil *float64
}

// Outlasts reports whether this is a sign-in of the same person that ends later than
// other. One whose end is not known is not compared: it is of another kind.
func (p *Principal) Outlasts(other *Principal) bool {
	return p.SignedInUntil != nil && other.SignedInUntil != nil &&
		*p.SignedInUntil > *other.SignedInUntil && p.Holder() == other.Holder()
}

// Holder names whom something is given to that they alone may use: the person, whichever
// sign-in they came with, or the link of somebody who did not sign in. Port of
// resume.holder_of.
func (p *Principal) Holder() string {
	who := []any{"link"}
	if p.IsOnlyALink() {
		who = append(who, p.Link.LinkHash)
	} else {
		who = []any{p.Claims["iss"], p.TenantID, p.SubjectID}
	}
	text, _ := json.Marshal(who) // Texts and nulls always encode.
	return string(text)
}

// IsOnlyALink reports whether the caller holds a tunnel link and did not sign in.
func (p *Principal) IsOnlyALink() bool {
	return p != nil && p.Link != nil && p.Link.SubjectID == p.SubjectID
}

// WithOnly is whoever holds link and did not sign in: they go by its name, and have no
// role of their own.
func WithOnly(link *Principal) *Principal {
	return &Principal{SubjectID: link.SubjectID, Roles: NewSet(), Scopes: NewSet(), Claims: map[string]any{}, Link: link}
}

// WithLink is whoever signed in as p and holds link; an anonymous caller goes by
// the link's name and has no role.
func (p *Principal) WithLink(link *Principal) *Principal {
	if p.SubjectID == "anonymous" {
		return WithOnly(link)
	}
	both := *p
	both.Link = link
	return &both
}

// NamesSession reports whether this is a grant for that one session: a share or control
// link, or an admin of it alone.
func (p *Principal) NamesSession(sessionID string) bool {
	return p.AdminSessionScope != nil && *p.AdminSessionScope == sessionID || strings.HasPrefix(p.SubjectID, "share:"+sessionID+":")
}

// Name returns DisplayName when set, else SubjectID (Principal.name property).
func (p *Principal) Name() string {
	if p.DisplayName != nil && *p.DisplayName != "" {
		return *p.DisplayName
	}
	return p.SubjectID
}

// AnonymousPrincipal ports _anonymous_principal(): subject "anonymous", the
// viewer role, and no scopes.
func AnonymousPrincipal() *Principal {
	return &Principal{
		SubjectID: "anonymous",
		Roles:     NewSet("viewer"),
		Scopes:    NewSet(),
		Claims:    map[string]any{},
	}
}

// Request is the transport-agnostic connection view an Authenticator resolves
// against: HTTP-ish headers, cookies, and the immediate TCP peer IP.
type Request struct {
	Headers  map[string]string
	Cookies  map[string]string
	SourceIP string
}

// Header returns the header value for key, matched case-insensitively (parity
// with Starlette's lower-cased header mapping).
func (r *Request) Header(key string) string {
	value, _ := r.lookupHeader(key)
	return value
}

// HasHeader reports whether the header arrived at all, even with an empty value.
func (r *Request) HasHeader(key string) bool {
	_, ok := r.lookupHeader(key)
	return ok
}

func (r *Request) lookupHeader(key string) (string, bool) {
	if r == nil || r.Headers == nil {
		return "", false
	}
	if v, ok := r.Headers[key]; ok {
		return v, true
	}
	lk := strings.ToLower(key)
	for k, v := range r.Headers {
		if strings.ToLower(k) == lk {
			return v, true
		}
	}
	return "", false
}

// Cookie returns a stripped, non-empty cookie value or "" (mirrors
// _cookie_value semantics: strip then treat empty as absent).
func (r *Request) Cookie(key string) string {
	if r == nil || r.Cookies == nil {
		return ""
	}
	return strings.TrimSpace(r.Cookies[key])
}

// Authenticator is the common interface every auth mode implements.
type Authenticator interface {
	Authenticate(ctx context.Context, req *Request) (*Principal, error)
}
