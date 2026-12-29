//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"encoding/base64"
	"encoding/pem"
	"math/big"
	"net/http"
	"strings"
	"testing"
	"time"

	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

const (
	sessionsPath  = "/api/sessions"          // for whoever is signed in
	approvalsPath = "/api/approvals"         // for admins
	consolesPath  = "/api/graphical-targets" // for a tenant
)

// just is a proof that needs nothing of the test it is in.
func just(p proof) func(*testing.T) proof { return func(*testing.T) proof { return p } }

// inAuth is a document of that section, and so on.
func inAuth(settings document) document       { return document{"auth": settings} }
func inServer(settings document) document     { return document{"server": settings} }
func inSecurity(settings document) document   { return document{"security": settings} }
func inGovernance(settings document) document { return document{"governance": settings} }

var (
	// byHeader is a server that is told who the caller is by a proxy.
	byHeader = inAuth(document{"mode": "header", "header_mode_acknowledged": true})
	// exposed is a server that others can reach, which is held to more. Nothing here
	// listens there: the listener is the test's own.
	exposed = inServer(document{"host": "0.0.0.0"})
)

// proxied is a request that a proxy, or the caller's own cookies, speaks for.
func proxied(path string, headers ...string) ask {
	a := ask{path: path, anonymous: true, header: map[string]string{}}
	for i := 0; i < len(headers); i += 2 {
		a.header[headers[i]] = headers[i+1]
	}
	return a
}

// isAlice asks whether the page knows its reader as alice.
func isAlice(a ask) func(*provenServer) any {
	return func(s *provenServer) any {
		return strings.Contains(strings.Join(s.do(a).header.Values("Set-Cookie"), ";"), "uterm_principal=alice")
	}
}

// setsCookie asks whether a page sets the cookie of that name.
func setsCookie(name string) func(*provenServer) any {
	return func(s *provenServer) any {
		return strings.Contains(strings.Join(s.do(ask{path: "/app/"}).header.Values("Set-Cookie"), ";"), name+"=")
	}
}

// keyPair is an RSA key, its public half as a PEM, and as the key set that an
// identity provider publishes.
func keyPair(t *testing.T) (key *rsa.PrivateKey, public string, published document) {
	t.Helper()
	key, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	text := func(number []byte) string { return base64.RawURLEncoding.EncodeToString(number) }
	return key, publicPEM(t, &key.PublicKey), document{"keys": []any{document{
		"kty": "RSA", "alg": "RS256", "use": "sig", "kid": "one",
		"n": text(key.N.Bytes()), "e": text(big.NewInt(int64(key.E)).Bytes()),
	}}}
}

func publicPEM(t *testing.T, key any) string {
	t.Helper()
	der, err := x509.MarshalPKIXPublicKey(key)
	if err != nil {
		t.Fatal(err)
	}
	return string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der}))
}

// byWebhook is a server whose callers are known to an identity provider at url.
func byWebhook(url string, more document) document {
	return inAuth(over(document{"identity_provider": "webhook", "webhook_idp_url": url, "webhook_idp_secret": proofKey}, more))
}

// idp is how an identity provider that knows everybody as an admin answers.
var idp = says{reply: document{"subject_id": "alice", "roles": []any{"admin"}}, withNonce: true}

// told asks whether the identity provider at e was told text.
func told(e *endpoint, a ask, text string) func(*provenServer) any {
	return func(s *provenServer) any {
		s.do(a)
		return e.called(s.window, func(c received) bool { return strings.Contains(c.body, text) })
	}
}

var authProofs = map[string]func(*testing.T) proof{
	"auth.mode": just(proof{
		given: inAuth(document{"header_mode_acknowledged": true}),
		set:   inAuth(document{"mode": "header"}),
		ask:   status(proxied(sessionsPath, "x-uterm-principal", "alice")), answers: [2]any{401, 200},
	}),
	"auth.principal_header": just(proof{
		given: byHeader, set: inAuth(document{"principal_header": "x-who"}),
		ask: isAlice(proxied("/app/", "X-Who", "alice")), answers: [2]any{false, true},
	}),
	"auth.role_header": just(proof{
		given: byHeader, set: inAuth(document{"role_header": "x-rank"}),
		ask:     status(proxied(approvalsPath, "x-uterm-principal", "alice", "X-Rank", "admin")),
		answers: [2]any{403, 200},
	}),
	"auth.tenant_header": just(proof{
		given: byHeader, set: inAuth(document{"tenant_header": "x-firm"}),
		ask:     status(proxied(consolesPath, "x-uterm-principal", "alice", "x-uterm-role", "admin", "X-Firm", "acme")),
		answers: [2]any{403, 200},
	}),
	"auth.principal_cookie": just(proof{
		given: byHeader, set: inAuth(document{"principal_cookie": "who"}),
		ask: status(proxied(sessionsPath, "Cookie", "who=alice")), answers: [2]any{401, 200},
	}),
	"auth.role_cookie": just(proof{
		given: byHeader, set: inAuth(document{"role_cookie": "rank"}),
		ask: status(proxied(approvalsPath, "Cookie", "uterm_principal=alice; rank=admin")), answers: [2]any{403, 200},
	}),
	"auth.tenant_cookie": just(proof{
		given: byHeader, set: inAuth(document{"tenant_cookie": "firm"}),
		ask:     status(proxied(consolesPath, "Cookie", "uterm_principal=alice; uterm_role=admin; firm=acme")),
		answers: [2]any{403, 200},
	}),
	"auth.surface_cookie": just(proof{
		set: inAuth(document{"surface_cookie": "where"}), ask: setsCookie("where"), answers: [2]any{false, true},
	}),
	"auth.token_cookie": func(*testing.T) proof {
		return proof{
			set: inAuth(document{"token_cookie": "ticket"}),
			ask: status(proxied(sessionsPath, "Cookie", "ticket="+token(nil))), answers: [2]any{401, 200},
		}
	},
	"auth.jwt_issuer": just(proof{
		set: inAuth(document{"jwt_issuer": "other"}), ask: status(ask{path: sessionsPath}), answers: [2]any{200, 401},
	}),
	"auth.jwt_audience": just(proof{
		set: inAuth(document{"jwt_audience": "other"}), ask: status(ask{path: sessionsPath}), answers: [2]any{200, 401},
	}),
	"auth.jwt_public_key_pem": just(proof{
		set: inAuth(document{"jwt_public_key_pem": otherKey}), ask: status(ask{path: sessionsPath}), answers: [2]any{200, 401},
	}),
	"auth.jwt_algorithms": just(proof{
		set: inAuth(document{"jwt_algorithms": []any{"HS512"}}), ask: status(ask{path: sessionsPath}), answers: [2]any{200, 401},
	}),
	"auth.jwt_jwks_url": func(t *testing.T) proof {
		key, _, published := keyPair(t)
		_, another, _ := keyPair(t)
		now := time.Now().Unix()
		signed := jwt.NewWithClaims(jwt.SigningMethodRS256, jwt.MapClaims{
			"sub": "alice", "iss": "provide-uterm", "aud": "provide-uterm-server", "iat": now, "exp": now + 600,
		})
		signed.Header["kid"] = "one"
		text, err := signed.SignedString(key)
		if err != nil {
			t.Fatal(err)
		}
		return proof{
			given: inAuth(document{"jwt_algorithms": []any{"RS256"}, "jwt_public_key_pem": another}),
			set:   inAuth(document{"jwt_jwks_url": newEndpoint(t, says{reply: published}).URL}),
			ask:   status(proxied(sessionsPath, "Authorization", "Bearer "+text)), answers: [2]any{401, 200},
		}
	},
	"auth.clock_skew_seconds": func(*testing.T) proof {
		return proof{
			set: inAuth(document{"clock_skew_seconds": 600}),
			ask: status(ask{path: sessionsPath, claims: document{"exp": time.Now().Unix() - 60}}), answers: [2]any{401, 200},
		}
	},
	"auth.jwt_roles_claim": just(proof{
		set: inAuth(document{"jwt_roles_claim": "groups"}),
		ask: status(ask{path: approvalsPath, claims: document{"groups": "admin"}}), answers: [2]any{403, 200},
	}),
	"auth.jwt_scopes_claim": just(proof{
		given: document{"sessions": []any{document{"session_id": "one", "auto_start": false}}},
		set:   inAuth(document{"jwt_scopes_claim": "permissions"}),
		ask: status(ask{path: sessionsPath + "/one/recording",
			claims: document{"roles": "admin", "permissions": "session.read"}}),
		answers: [2]any{200, 403},
	}),
	"auth.jwt_tenant_claim": just(proof{
		set: inAuth(document{"jwt_tenant_claim": "firm"}),
		ask: status(ask{path: consolesPath, claims: document{"roles": "admin", "firm": "acme"}}), answers: [2]any{403, 200},
	}),
	"auth.jwt_default_role": just(proof{
		set: inAuth(document{"jwt_default_role": "admin"}),
		ask: status(ask{path: approvalsPath, claims: document{}}), answers: [2]any{403, 200},
	}),
	// It is where the keys are fetched from, which a shared secret does not go with.
	"auth.cf_access_team_domain": just(proof{
		set: inAuth(document{"cf_access_team_domain": "team.example.test"}), ask: running, answers: [2]any{"running", notStarted},
	}),
	"auth.worker_bearer_token": just(proof{
		set: inAuth(document{"worker_bearer_token": otherKey}),
		ask: func(s *provenServer) any {
			conn, _ := s.dial("/ws/worker/w1/term", http.Header{"Authorization": {"Bearer " + otherKey}})
			return conn != nil && s.soon(func() bool { return s.hub.Registry.Get("w1") != nil })
		},
		answers: [2]any{false, true},
	}),
	"auth.api_keys_enabled": just(proof{
		set: inAuth(document{"api_keys_enabled": true}),
		ask: func(s *provenServer) any {
			made := s.do(ask{path: "/api/keys", claims: document{"roles": "admin", "tenant_id": "acme"},
				body: document{"name": "one", "scopes": []any{"viewer"}}})
			key, _ := made.object["key"].(string)
			return s.do(proxied(sessionsPath, "X-API-Key", key)).status
		},
		answers: [2]any{401, 200},
	}),
	"auth.gateways": func(t *testing.T) proof {
		key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		return proof{
			set: inAuth(document{"gateways": []any{document{"id": "office", "public_key": publicPEM(t, &key.PublicKey)}}}),
			ask: status(ask{path: "/api/ssh-keys"}), answers: [2]any{404, 200},
		}
	},
	"auth.header_mode_acknowledged": just(proof{
		given: inAuth(document{"mode": "header"}), set: inAuth(document{"header_mode_acknowledged": true}),
		ask: running, answers: [2]any{notStarted, "running"},
	}),
	"auth.require_jwt_in_production": just(proof{
		given: inAuth(document{"jwt_public_key_pem": "secret"}), set: inAuth(document{"require_jwt_in_production": true}), // pragma: allowlist secret
		ask: running, answers: [2]any{"running", notStarted},
	}),
	"auth.trusted_proxy_ips": just(proof{
		given: byHeader, set: inAuth(document{"trusted_proxy_ips": []any{"10.0.0.1"}}),
		ask: status(proxied(sessionsPath, "x-uterm-principal", "alice")), answers: [2]any{200, 401},
	}),
	"auth.delegate_roles": just(proof{
		set: inAuth(document{"delegate_roles": false}),
		ask: func(s *provenServer) any {
			ws := &wiringConn{principal: &hub.Principal{SubjectID: "u1", Roles: map[string]bool{"admin": true}, Claims: document{}}}
			asked, err := s.hub.State.PreparePolicyContext(context.Background(), ws, "w1", nil)
			if err != nil || asked.Role == nil {
				s.Fatalf("%v, %v", asked, err)
			}
			return *asked.Role
		},
		answers: [2]any{"admin", "viewer"},
	}),
	"auth.allow_adhoc_browser_observers": just(proof{
		set: inAuth(document{"allow_adhoc_browser_observers": true}),
		ask: func(s *provenServer) any {
			s.worker("w1")
			_, status := s.dial("/ws/browser/w1/term", ask{claims: document{"roles": "viewer"}}.headers())
			return status
		},
		answers: [2]any{403, 101},
	}),

	"auth.identity_provider": func(t *testing.T) proof {
		return proof{
			given: over(byWebhook(newEndpoint(t, idp).URL, nil), inAuth(document{"identity_provider": "local"})),
			set:   inAuth(document{"identity_provider": "webhook"}),
			ask:   status(ask{path: sessionsPath, anonymous: true}), answers: [2]any{401, 200},
		}
	},
	"auth.webhook_idp_url": func(t *testing.T) proof {
		return proof{
			given: byWebhook(newEndpoint(t, says{status: http.StatusTeapot}).URL, nil),
			set:   inAuth(document{"webhook_idp_url": newEndpoint(t, idp).URL}),
			ask:   status(ask{path: sessionsPath}), answers: [2]any{401, 200},
		}
	},
	"auth.webhook_idp_secret": func(t *testing.T) proof {
		return proof{
			given: byWebhook(newEndpoint(t, idp).URL, nil), set: inAuth(document{"webhook_idp_secret": otherKey}),
			ask: status(ask{path: sessionsPath}), answers: [2]any{200, 401},
		}
	},
	"auth.webhook_idp_timeout_s": func(t *testing.T) proof {
		slow := idp
		slow.slow = 300 * time.Millisecond
		return proof{
			given: byWebhook(newEndpoint(t, slow).URL, document{"webhook_idp_timeout_s": 60}),
			set:   inAuth(document{"webhook_idp_timeout_s": 0.05}),
			ask:   status(ask{path: sessionsPath}), answers: [2]any{200, 401},
		}
	},
	"auth.webhook_idp_require_signed_response": func(t *testing.T) proof {
		unsigned := idp
		unsigned.unsigned = true
		return proof{
			given: byWebhook(newEndpoint(t, unsigned).URL, nil),
			set:   inAuth(document{"webhook_idp_require_signed_response": false}),
			ask:   status(ask{path: sessionsPath}), answers: [2]any{401, 200},
		}
	},
	"auth.webhook_idp_require_response_nonce": func(t *testing.T) proof {
		forgetful := idp
		forgetful.withNonce = false
		return proof{
			given: byWebhook(newEndpoint(t, forgetful).URL, nil),
			set:   inAuth(document{"webhook_idp_require_response_nonce": true}),
			ask:   status(ask{path: sessionsPath}), answers: [2]any{200, 401},
		}
	},
	"auth.webhook_idp_forward_headers": func(t *testing.T) proof {
		e := newEndpoint(t, idp)
		return proof{
			given: byWebhook(e.URL, nil), set: inAuth(document{"webhook_idp_forward_headers": []any{"X-Team"}}),
			ask: told(e, proxied(sessionsPath, "X-Team", "blue"), "blue"), answers: [2]any{false, true},
		}
	},
	"auth.webhook_idp_forward_cookies": func(t *testing.T) proof {
		e := newEndpoint(t, idp)
		return proof{
			given: byWebhook(e.URL, nil), set: inAuth(document{"webhook_idp_forward_cookies": []any{"team"}}),
			ask: told(e, proxied(sessionsPath, "Cookie", "team=blue"), "blue"), answers: [2]any{false, true},
		}
	},
}
