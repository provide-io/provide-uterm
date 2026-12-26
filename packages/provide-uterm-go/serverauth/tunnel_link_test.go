//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"reflect"
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// engine is a policy engine that allows everything and remembers whom it was
// asked about.
type engine struct{ asked []string }

func (e *engine) ask(p *Principal) bool {
	who := p.SubjectID
	for _, role := range p.Roles.Sorted() {
		who += " " + role
	}
	if p.Link != nil {
		who += " with a link"
	}
	e.asked = append(e.asked, who)
	return true
}

func (e *engine) CapabilitiesFor(p *Principal) Set          { e.ask(p); return NewSet("session.read") }
func (e *engine) HasCapability(p *Principal, _ string) bool { return e.ask(p) }
func (e *engine) IsAdmin(p *Principal) bool                 { return e.ask(p) }
func (e *engine) CanCreateSession(p *Principal) bool        { return e.ask(p) }
func (e *engine) IsOwner(p *Principal, _ *serverconfig.SessionDefinition) bool {
	return e.ask(p)
}

func (e *engine) CanReadSession(p *Principal, _ *serverconfig.SessionDefinition) bool {
	return e.ask(p)
}

func (e *engine) CanReadRecording(p *Principal, _ *serverconfig.SessionDefinition) bool {
	return e.ask(p)
}

func (e *engine) CanMutateSession(p *Principal, _ *serverconfig.SessionDefinition, _ string) bool {
	return e.ask(p)
}

func (e *engine) CanReadProfile(p *Principal, _ *serverconfig.ConnectionProfile) bool {
	return e.ask(p)
}

func (e *engine) CanMutateProfile(p *Principal, _ *serverconfig.ConnectionProfile) bool {
	return e.ask(p)
}

func (e *engine) ResolveBrowserRole(p *Principal, _ *serverconfig.SessionDefinition) string {
	e.ask(p)
	return "admin"
}

func controlLink(id string) *Principal {
	return &Principal{SubjectID: "share:" + id + ":operator", Roles: NewSet("admin"), Scopes: NewSet("*"), AdminSessionScope: &id}
}

// A policy engine judges the link at the terminal only. Nobody signed in, so it is
// asked about nothing else.
func TestAnEngineJudgesTheLinkAtTheTerminalOnly(t *testing.T) {
	policy := &engine{}
	authz := NewAuthorizationServiceWith(policy)
	guest := AnonymousPrincipal().WithLink(controlLink("A"))
	session, profile := &serverconfig.SessionDefinition{SessionID: "A"}, &serverconfig.ConnectionProfile{Owner: "alice"}
	if !authz.CanReadSession(guest, session) || !authz.CanReadRecording(guest, session) ||
		!authz.CanDriveSession(guest, session, "session.control.hijack") || authz.ResolveBrowserRole(guest, session) != "admin" {
		t.Error("the link does not drive the terminal")
	}
	if want := slices.Repeat([]string{"share:A:operator admin"}, 4); !reflect.DeepEqual(policy.asked, want) {
		t.Errorf("asked about %q", policy.asked)
	}

	policy.asked = nil
	if authz.CanMutateSession(guest, session, "session.control.update") || authz.CanReadSessionWithoutLink(guest, session) ||
		authz.IsAdmin(guest) || authz.IsOwner(guest, session) || authz.HasCapability(guest, "session.read") ||
		authz.CanCreateSession(guest) || authz.CanReadProfile(guest, profile) || authz.CanMutateProfile(guest, profile) ||
		len(authz.CapabilitiesFor(guest)) != 0 {
		t.Error("the link is good for more than the terminal")
	}
	if policy.asked != nil {
		t.Errorf("asked about %q", policy.asked)
	}
}

// Whoever signed in is judged without the link, and is no less for holding one.
func TestAnEngineJudgesWhoSignedInWithoutTheLink(t *testing.T) {
	policy := &engine{}
	authz := NewAuthorizationServiceWith(policy)
	own := &Principal{SubjectID: "bob", Roles: NewSet("viewer")}
	bob, session := own.WithLink(controlLink("A")), &serverconfig.SessionDefinition{SessionID: "A"}
	if own.Link != nil || bob.IsOnlyALink() {
		t.Error("who signed in was changed")
	}
	if !authz.CanReadSessionWithoutLink(bob, session) || !reflect.DeepEqual(policy.asked, []string{"bob viewer"}) {
		t.Errorf("asked about %q", policy.asked)
	}
}

// The viewer cutoff takes back what a viewer's token gives, and not a tunnel link.
func TestARevokedShareViewerWhoHoldsALinkHasTheLink(t *testing.T) {
	authz := NewAuthorizationService()
	session := &serverconfig.SessionDefinition{SessionID: "A", Visibility: "private"}
	viewer := &Principal{SubjectID: "share:A:x", Roles: NewSet("viewer")}
	if _, err := authz.RevokeShareViewers("A", 1); err != nil {
		t.Fatal(err)
	}
	both := viewer.WithLink(controlLink("A"))
	if authz.CanReadSession(viewer, session) || authz.CanReadSessionWithoutLink(both, session) {
		t.Error("the revoked token is good")
	}
	if !authz.CanReadSession(both, session) || authz.ShareViewerRevoked(both, "A") {
		t.Error("the link is not")
	}
}
