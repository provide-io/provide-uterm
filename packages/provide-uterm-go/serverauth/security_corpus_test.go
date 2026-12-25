//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"os"
	"reflect"
	"testing"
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
	provider := NewLocalIdentityProvider(auth, nil)
	for _, row := range rows {
		got := provider.PrincipalFromHeaderAuth(&Request{Headers: row.Headers, Cookies: row.Cookies})
		if got.SubjectID != row.Subject || !reflect.DeepEqual(got.Roles.Sorted(), row.Roles) ||
			!reflect.DeepEqual(got.TenantID, row.Tenant) {
			t.Errorf("%s: %q %v %v, want %q %v %v", row.Name,
				got.SubjectID, got.Roles.Sorted(), got.TenantID, row.Subject, row.Roles, row.Tenant)
		}
	}
}
