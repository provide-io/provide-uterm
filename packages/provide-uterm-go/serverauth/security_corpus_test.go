//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"testing"
	"time"

	jwt "github.com/golang-jwt/jwt/v5"
)

// securityCorpus decodes one section of security_identity_golden.json, recorded
// from the reference by
// packages/provide-uterm-ts/testdata/gen_security_identity_golden.py.
func securityCorpus(t *testing.T, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_identity_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], into); err != nil {
		t.Fatalf("%s: %v", section, err)
	}
	if v := reflect.ValueOf(into).Elem(); v.Kind() == reflect.Slice && v.Len() == 0 {
		t.Fatalf("%s has no rows", section)
	}
}

// TestHeaderModeCorpus: once a proxy sends any identity header, the caller's
// own cookies fill in nothing it left out.
func TestHeaderModeCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		Headers map[string]string
		Cookies map[string]string
		Subject string
		Roles   []string
		Tenant  *string
	}
	securityCorpus(t, "header_mode", &rows)
	auth := headerAuthConfig()
	auth.TenantHeader, auth.TenantCookie = "x-uterm-tenant", "uterm_tenant"
	provider := NewLocalIdentityProvider(auth, nil, nil)
	for _, row := range rows {
		got := provider.PrincipalFromHeaderAuth(&Request{Headers: row.Headers, Cookies: row.Cookies})
		if got.SubjectID != row.Subject || !reflect.DeepEqual(got.Roles.Sorted(), row.Roles) ||
			!reflect.DeepEqual(got.TenantID, row.Tenant) {
			t.Errorf("%s: %q %v %v, want %q %v %v", row.Name,
				got.SubjectID, got.Roles.Sorted(), got.TenantID, row.Subject, row.Roles, row.Tenant)
		}
	}
}

// TestAdminSessionScopeCorpus: a token that asks to be confined to one session
// is confined, and one whose request cannot be read is refused.
func TestAdminSessionScopeCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		Claims  map[string]any
		Refused bool
		Scope   *string
	}
	securityCorpus(t, "admin_session_scope", &rows)
	provider := NewLocalIdentityProvider(jwtAuthConfig(), nil, nil)
	for _, row := range rows {
		claims := jwt.MapClaims{
			"sub": "ada", "roles": []string{"admin"}, "iss": "provide-uterm",
			"aud": "provide-uterm-server", "exp": time.Now().Unix() + 60,
		}
		for name, value := range row.Claims {
			claims[name] = value
		}
		token, err := jwt.NewWithClaims(jwt.SigningMethodHS256, claims).SignedString([]byte(testKey))
		if err != nil {
			t.Fatal(err)
		}
		got, err := provider.PrincipalFromJWTToken(token)
		if row.Refused {
			if err == nil {
				t.Errorf("%s: accepted with scope %v", row.Name, got.AdminSessionScope)
			}
			continue
		}
		if err != nil || !reflect.DeepEqual(got.AdminSessionScope, row.Scope) {
			t.Errorf("%s: %+v, %v", row.Name, got, err)
			continue
		}
		if global := (LocalAuthorizationProvider{}).IsAdmin(got); global != (row.Scope == nil) {
			t.Errorf("%s: global admin = %v", row.Name, global)
		}
	}
}

// TestWebhookAllowCorpus: only the JSON literal true allows.
func TestWebhookAllowCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		Body    string
		Allowed bool
	}
	securityCorpus(t, "webhook_allow", &rows)
	for _, row := range rows {
		if got := webhookAllows(t, row.Body); got != row.Allowed {
			t.Errorf("%s: %s allowed = %v", row.Name, row.Body, got)
		}
	}
	// encoding/json matches a struct's field in any letter case; the reference
	// reads the key as it is spelled.
	if webhookAllows(t, `{"ALLOW": true}`) {
		t.Error("a differently spelled key allowed")
	}
}

func webhookAllows(t *testing.T, body string) bool {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(body))
	}))
	defer srv.Close()
	return NewWebhookAuthorizationProvider(srv.URL, "", 2, nil).IsAdmin(AnonymousPrincipal())
}

// TestWebhookTimestampCorpus: a signature is fresh only at an instant, so a
// timestamp that names none never verifies.
func TestWebhookTimestampCorpus(t *testing.T) {
	var section struct {
		Secret string
		Body   string
		Now    float64
		Cases  []struct {
			Timestamp string
			Signature string
			Verifies  bool
		}
	}
	securityCorpus(t, "webhook_timestamps", &section)
	if len(section.Cases) == 0 {
		t.Fatal("webhook_timestamps has no rows")
	}
	for _, row := range section.Cases {
		if BuildWebhookSignature(section.Secret, []byte(section.Body), row.Timestamp) != row.Signature {
			t.Errorf("%s: signature differs from the reference", row.Timestamp)
		}
		got := VerifyWebhookSignature(section.Secret, []byte(section.Body), row.Signature, row.Timestamp,
			DefaultMaxAgeS, &section.Now)
		if got != row.Verifies {
			t.Errorf("%s: verifies = %v", row.Timestamp, got)
		}
	}
}

// TestWebhookBrowserRoleCorpus: a role is taken only from an answer signed with
// the shared secret.
func TestWebhookBrowserRoleCorpus(t *testing.T) {
	var section struct {
		Now   float64
		Cases []struct {
			Name    string
			Body    string
			Headers map[string]string
			Secret  string
			Status  int
			Role    string
		}
	}
	securityCorpus(t, "webhook_browser_role", &section)
	if len(section.Cases) == 0 {
		t.Fatal("webhook_browser_role has no rows")
	}
	for _, row := range section.Cases {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			for name, value := range row.Headers {
				w.Header().Set(name, value)
			}
			w.WriteHeader(row.Status)
			_, _ = w.Write([]byte(row.Body))
		}))
		provider := NewWebhookAuthorizationProvider(srv.URL, row.Secret, 2, nil)
		provider.Now = func() float64 { return section.Now }
		if got := provider.ResolveBrowserRole(AnonymousPrincipal(), nil); got != row.Role {
			t.Errorf("%s: role %q, want %q", row.Name, got, row.Role)
		}
		srv.Close()
	}
}
