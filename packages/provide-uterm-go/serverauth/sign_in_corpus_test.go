//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"os"
	"testing"
	"time"

	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// TestSignInCorpus replays the ends of sign-ins of withdrawn_golden.json, and which newer
// one is of the same person.
func TestSignInCorpus(t *testing.T) {
	type signIn struct {
		Issuer, Tenant *string
		Subject        string
		GoodUntil      *float64 `json:"good_until"`
	}
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/withdrawn_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		SignIns []struct {
			Exp       json.Number
			SkewS     int      `json:"clock_skew_seconds"`
			GoodUntil *float64 `json:"good_until"`
		} `json:"sign_ins"`
		NewerSignIns []struct {
			Before, Newer signIn
			Carries       bool
		} `json:"newer_sign_ins"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.SignIns) < 7 || len(corpus.NewerSignIns) < 12 {
		t.Fatalf("%d and %d rows, %v", len(corpus.SignIns), len(corpus.NewerSignIns), err)
	}

	secret := "not-a-secret-only-for-this-corpus-xx" // pragma: allowlist secret
	for _, row := range corpus.SignIns {
		auth := serverconfig.DefaultServerConfig().Auth
		auth.Mode, auth.JWTAlgorithms, auth.JWTPublicKeyPEM = "jwt", []string{"HS256"}, &secret
		auth.ClockSkewSeconds = row.SkewS
		provider := NewLocalIdentityProvider(&auth, nil, nil)
		provider.now = func() time.Time { return time.Unix(1_799_999_999, 0) }
		token, err := jwt.NewWithClaims(jwt.SigningMethodHS256, jwt.MapClaims{
			"sub": "alice", "iss": auth.JWTIssuer, "aud": auth.JWTAudience, "exp": row.Exp,
		}).SignedString([]byte(secret))
		if err != nil {
			t.Fatal(err)
		}
		p, err := provider.PrincipalFromJWTToken(token)
		if err != nil {
			t.Errorf("exp %s: %v", row.Exp, err)
			continue
		}
		until := *p.SignedInUntil
		if never := until >= 1<<53; never != (row.GoodUntil == nil) || !never && until != *row.GoodUntil {
			t.Errorf("exp %s with %d: until %f", row.Exp, row.SkewS, until)
		}
	}

	principal := func(said signIn) *Principal {
		p := &Principal{SubjectID: said.Subject, TenantID: said.Tenant, SignedInUntil: said.GoodUntil, Claims: map[string]any{}}
		if said.Issuer != nil {
			p.Claims["iss"] = *said.Issuer
		}
		return p
	}
	for i, row := range corpus.NewerSignIns {
		if carries := principal(row.Newer).Outlasts(principal(row.Before)); carries != row.Carries {
			t.Errorf("row %d: %t", i, carries)
		}
	}
}

func TestHearing(t *testing.T) {
	var questions []string
	unanswered := func(question string) { questions = append(questions, question) }
	p := &Principal{SubjectID: "bob", Roles: NewSet("operator"), Scopes: NewSet("*"), Claims: map[string]any{}}
	session := &serverconfig.SessionDefinition{SessionID: "s1", ConnectorType: "shell", Visibility: "public"}

	NewAuthorizationService().Hearing(unanswered).IsAdmin(p) // which is an answer
	away := NewAuthorizationServiceWith(NewWebhookAuthorizationProvider("http://169.254.169.254/", "", 1, nil))
	away.IsAdmin(p) // and nobody hears it
	if len(questions) != 0 {
		t.Fatalf("%v", questions)
	}
	heard := away.Hearing(unanswered)
	if heard.CanReadSession(p, session) || heard.ResolveBrowserRole(p, session) != "viewer" || len(heard.CapabilitiesFor(p)) != 0 {
		t.Error("no answer is not the least")
	}
	if len(questions) != 3 || questions[0] != "session.read" || questions[1] != "resolve_role" || questions[2] != "capabilities" {
		t.Errorf("%v", questions)
	}
	if _, err := heard.RevokeShareViewers("s1", 1); err != nil || len(away.ShareViewerRevokedSessions()) != 1 {
		t.Error("it is another one that heard")
	}
}

func TestFindAKey(t *testing.T) {
	keys := NewApiKeyStore()
	_, made := keys.Create("k", nil, nil)
	keys.Revoke(made.KeyID)
	if key, known := keys.Find(made.KeyID); !known || !key.Revoked || key.Name != "k" {
		t.Errorf("%+v %t", key, known)
	}
	if _, known := keys.Find("other"); known {
		t.Error("there is no other")
	}
}

func TestBrowserRole(t *testing.T) {
	acme := "acme"
	who := func(role string, tenant *string) *Principal {
		return &Principal{SubjectID: "bob", TenantID: tenant, Roles: NewSet(role), Scopes: NewSet("*"), Claims: map[string]any{}}
	}
	session := &serverconfig.SessionDefinition{SessionID: "s1", ConnectorType: "shell", Visibility: "public", TenantID: &acme}
	hidden := &serverconfig.SessionDefinition{SessionID: "s1", ConnectorType: "shell", Visibility: "private", TenantID: &acme}
	authz := NewAuthorizationService()
	for _, row := range []struct {
		who         *Principal
		session     *serverconfig.SessionDefinition
		adhoc       bool
		role        string
		onlyWatches bool
	}{
		{who("operator", &acme), session, false, "operator", false},
		{who("operator", nil), session, false, "viewer", true},
		{who("operator", &acme), hidden, false, "", false},
		{who("admin", nil), nil, false, "admin", false},
		{who("admin", &acme), nil, false, "", false},
		{who("operator", nil), nil, true, "operator", false},
		{who("viewer", nil), nil, true, "viewer", false},
		{who("admin", &acme), nil, true, "viewer", true},
	} {
		if role, onlyWatches := authz.BrowserRole(row.who, row.session, row.adhoc); role != row.role || onlyWatches != row.onlyWatches {
			t.Errorf("%v of %v: %s %t", row.who.Roles, row.who.TenantID, role, onlyWatches)
		}
	}
	if !LowerRole("viewer", "operator") || LowerRole("admin", "operator") || LowerRole("admin", "admin") {
		t.Error("the order of the roles")
	}
}
