//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"os"
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// jwtRow is a token, the settings it is judged under and who it makes its bearer.
type jwtRow struct {
	Name     string         `json:"name"`
	Token    string         `json:"token"`
	Settings map[string]any `json:"settings"`
	Result   struct {
		Accepted bool     `json:"accepted"`
		Subject  string   `json:"subject_id"`
		Tenant   *string  `json:"tenant_id"`
		Roles    []string `json:"roles"`
		Scopes   []string `json:"scopes"`
	} `json:"result"`
}

// TestJWTCorpus replays the tokens of
// packages/provide-uterm-ts/testdata/gen_serverjwt_golden.py: which are let in, and as
// whom, where a setting may name a claim that stands below others.
func TestJWTCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/serverjwt_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Secret  string   `json:"secret"`
		Vectors []jwtRow `json:"vectors"`
		Edges   []jwtRow `json:"edge_vectors"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	rows := slices.Concat(corpus.Vectors, corpus.Edges)
	if len(rows) < 60 {
		t.Fatalf("%d rows", len(rows))
	}
	for _, row := range rows {
		auth := serverconfig.DefaultServerConfig().Auth
		auth.Mode = "jwt"
		auth.JWTAlgorithms = []string{"HS256"}
		auth.JWTPublicKeyPEM = &corpus.Secret
		if row.Name == "no_key_configured" {
			auth.JWTPublicKeyPEM = nil
		}
		settings, _ := json.Marshal(row.Settings)
		if err := json.Unmarshal(settings, &auth); err != nil {
			t.Fatal(err)
		}
		principal, err := NewLocalIdentityProvider(&auth, nil, nil).PrincipalFromJWTToken(row.Token)
		if (err == nil) != row.Result.Accepted {
			t.Errorf("%s: %v, want accepted: %v", row.Name, err, row.Result.Accepted)
			continue
		}
		if err != nil {
			continue
		}
		if principal.SubjectID != row.Result.Subject || value(principal.TenantID) != value(row.Result.Tenant) ||
			!slices.Equal(principal.Roles.Sorted(), row.Result.Roles) || !slices.Equal(principal.Scopes.Sorted(), row.Result.Scopes) {
			t.Errorf("%s: %s of %q with %v and %v, want %+v", row.Name, principal.SubjectID, value(principal.TenantID),
				principal.Roles.Sorted(), principal.Scopes.Sorted(), row.Result)
		}
	}
}
