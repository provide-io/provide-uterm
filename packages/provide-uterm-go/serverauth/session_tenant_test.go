//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// Whoever has no tenant is of none, and only an admin among them, or whoever holds a
// grant for that one session, reaches what belongs to a tenant.
func TestWhatBelongsToSomebody(t *testing.T) {
	authz := NewAuthorizationService()
	acme, globex, here, elsewhere := "acme", "globex", "s1", "s2"
	for _, row := range []struct {
		name             string
		who              *Principal
		session          *string
		belongs, profile bool
	}{
		{"their tenant", &Principal{SubjectID: "eve", TenantID: &acme}, &acme, true, true},
		{"another", &Principal{SubjectID: "eve", TenantID: &globex, Roles: NewSet("admin")}, &acme, false, false},
		{"none, to somebody of one", &Principal{SubjectID: "eve", TenantID: &acme, Roles: NewSet("admin")}, nil, false, false},
		{"none, to somebody of none", &Principal{SubjectID: "eve"}, nil, true, true},
		{"one, to somebody of none", &Principal{SubjectID: "eve"}, &acme, false, false},
		{"one, to an admin of none", &Principal{SubjectID: "root", Roles: NewSet("admin")}, &acme, true, true},
		{"one, to an admin of the session", &Principal{SubjectID: "guest", Roles: NewSet("admin"), AdminSessionScope: &here}, &acme, true, false},
		{"one, to an admin of another", &Principal{SubjectID: "guest", Roles: NewSet("admin"), AdminSessionScope: &elsewhere}, &acme, false, false},
		{"one, to a link", &Principal{SubjectID: "share:s1:7"}, &acme, true, false},
		{"one, to a link to another", &Principal{SubjectID: "share:s2:7"}, &acme, false, false},
	} {
		session := &serverconfig.SessionDefinition{SessionID: "s1", TenantID: row.session, Visibility: "private"}
		if got := authz.Belongs(row.who, session); got != row.belongs {
			t.Errorf("%s: belongs %v", row.name, got)
		}
		if got := authz.Reaches(row.who, session); got != row.belongs {
			t.Errorf("%s: reaches %v", row.name, got)
		}
		if got := authz.CanKnowOf(row.who, session); got != row.belongs {
			t.Errorf("%s: knows of it %v", row.name, got)
		}
		session.Visibility = "public"
		if !authz.CanKnowOf(row.who, session) {
			t.Errorf("%s: does not know of a public one", row.name)
		}
		if got := authz.ProfileBelongs(row.who, &serverconfig.ConnectionProfile{TenantID: row.session}); got != row.profile {
			t.Errorf("%s: a profile belongs %v", row.name, got)
		}
	}
}

func TestTheTenantOfAKey(t *testing.T) {
	keys := NewApiKeyStore()
	_, record, err := keys.CreateForTenant("acme", "k", NewSet("viewer"), nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := keys.TenantOf(record.KeyID); got != "acme" {
		t.Errorf("it is of %q", got)
	}
	if got := keys.TenantOf("nowhere"); got != "" {
		t.Errorf("one that is not there is of %q", got)
	}
}
