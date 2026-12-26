//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"strings"
	"testing"
)

// What a setting says of a tenant is kept as it is, and refused if it is no tenant's id.
func TestConfiguredTenants(t *testing.T) {
	document := func(tenant string) map[string]any {
		return map[string]any{
			"pam":      map[string]any{"tenant_id": tenant},
			"sessions": []any{map[string]any{"session_id": "s1", "connector_type": "shell", "tenant_id": tenant}},
		}
	}
	cfg, err := ConfigFromMapping(document("acme"))
	if err != nil {
		t.Fatal(err)
	}
	if session, pam := cfg.Sessions[0].TenantID, cfg.Pam.TenantID; session == nil || *session != "acme" || pam == nil || *pam != "acme" {
		t.Errorf("%v and %v", session, pam)
	}
	for _, section := range []string{"pam", "sessions"} {
		wrong := map[string]any{section: document("no/tenant")[section]}
		if _, err := ConfigFromMapping(wrong); err == nil || !strings.Contains(err.Error(), "tenant_id must match") {
			t.Errorf("%s: %v", section, err)
		}
	}
}
