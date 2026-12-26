//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// Only somebody who signed in as an admin of the whole server has to do with a
// ushell, whoever owns it, and by no link.
func TestAUshellIsForAdmins(t *testing.T) {
	alice, one := "alice", "one"
	session := &serverconfig.SessionDefinition{SessionID: "one", ConnectorType: "ushell", Owner: &alice, Visibility: "public"}
	profile := &serverconfig.ConnectionProfile{Owner: "alice", ConnectorType: "ushell", Visibility: "shared"}
	admin := func() *Principal { return &Principal{SubjectID: "carol", Roles: NewSet("admin"), Scopes: NewSet("*")} }
	confined := admin()
	confined.AdminSessionScope = &one
	owner := &Principal{SubjectID: "alice", Roles: NewSet("operator"), Scopes: NewSet("*")}
	for name, row := range map[string]struct {
		who *Principal
		may bool
	}{
		"an admin":                {admin(), true},
		"an admin with a link":    {admin().WithLink(controlLink("one")), true},
		"an admin of one session": {confined, false},
		"the owner":               {owner, false},
		"the owner with a link":   {owner.WithLink(controlLink("one")), false},
		"nobody but for a link":   {AnonymousPrincipal().WithLink(controlLink("one")), false},
		"nobody":                  {AnonymousPrincipal(), false},
	} {
		authz, role := NewAuthorizationService(), "viewer"
		if row.may {
			role = "admin"
		}
		for what, got := range map[string]bool{
			"use":        authz.CanUseConnector(row.who, "ushell"),
			"use, wide":  authz.CanUseConnector(row.who, " ushell "),
			"read":       authz.CanReadSession(row.who, session),
			"recording":  authz.CanReadRecording(row.who, session),
			"mutate":     authz.CanMutateSession(row.who, session, "session.control.update"),
			"drive":      authz.CanDriveSession(row.who, session, "session.control.mode"),
			"profile":    authz.CanReadProfile(row.who, profile),
			"profile, w": authz.CanMutateProfile(row.who, profile),
			"role":       authz.ResolveBrowserRole(row.who, session) == "admin",
		} {
			if got != row.may {
				t.Errorf("%s: %s is %v", name, what, got)
			}
		}
		if got := authz.ResolveBrowserRole(row.who, session); got != role {
			t.Errorf("%s: the role is %q", name, got)
		}
		if authz.IsOwner(row.who, session) || !authz.CanUseConnector(row.who, "shell") {
			t.Errorf("%s: owns it, or may not use a shell", name)
		}
	}
}

// adminOf is a policy engine that allows everything, and knows who is an admin.
type adminOf struct {
	engine
	admin bool
}

func (a *adminOf) IsAdmin(*Principal) bool { return a.admin }

// A policy engine says who is an admin; what it says of the session itself counts
// for nobody else.
func TestAPolicyEngineDoesNotOpenAUshell(t *testing.T) {
	session := &serverconfig.SessionDefinition{SessionID: "one", ConnectorType: "ushell"}
	alice := &Principal{SubjectID: "alice", Roles: NewSet("admin"), Scopes: NewSet("*")}
	for _, admin := range []bool{false, true} {
		authz := NewAuthorizationServiceWith(&adminOf{admin: admin})
		role := authz.ResolveBrowserRole(alice, session)
		if authz.CanReadSession(alice, session) != admin || authz.IsOwner(alice, session) != admin || (role == "admin") != admin {
			t.Errorf("admin %v: the engine opened it, or did not", admin)
		}
	}
}

// Only an admin of the whole server sets up what reaches the server's machine, whatever
// a policy engine says and not by a link.
func TestWhoSetsUpWhatReachesTheMachine(t *testing.T) {
	one := "one"
	admin := func() *Principal { return &Principal{SubjectID: "carol", Roles: NewSet("admin"), Scopes: NewSet("*")} }
	confined := admin()
	confined.AdminSessionScope = &one
	ofATenant := admin()
	ofATenant.TenantID = &one
	for name, row := range map[string]struct {
		who *Principal
		may bool
	}{
		"an admin":                {admin(), true},
		"an admin with a link":    {admin().WithLink(controlLink("one")), true},
		"an admin of one session": {confined, false},
		"an admin of a tenant":    {ofATenant, false},
		"an operator":             {&Principal{SubjectID: "alice", Roles: NewSet("operator"), Scopes: NewSet("*")}, false},
		"nobody but for a link":   {AnonymousPrincipal().WithLink(controlLink("one")), false},
		"nobody":                  {AnonymousPrincipal(), false},
	} {
		authz := NewAuthorizationService()
		for _, kind := range []string{"pty", "pty_capture", " pty "} {
			if got := authz.CanSetUpConnector(row.who, kind); got != row.may {
				t.Errorf("%s: %q is %v", name, kind, got)
			}
		}
		if !authz.CanSetUpConnector(row.who, "shell") || !authz.CanUseConnector(row.who, "pty") {
			t.Errorf("%s: may not set up a shell, or have to do with a pty", name)
		}
	}
}
