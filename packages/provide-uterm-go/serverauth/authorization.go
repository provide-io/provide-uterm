//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"slices"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// RoleCapabilities ports authorization.ROLE_CAPABILITIES — the RBAC map of
// role → granted capability set.
var RoleCapabilities = map[string]Set{
	"viewer": NewSet(
		"session.read", "session.recording.read",
		"graphical.target.read",
	),
	"operator": NewSet(
		"session.read", "session.recording.read",
		"session.control.create", "session.control.connect",
		"session.control.mode", "session.control.clear", "session.control.update",
		"graphical.target.read",
		"graphical.target.manage",
		"graphical.session.attach",
	),
	"admin": NewSet(
		"session.read", "session.recording.read",
		"session.control.create", "session.control.connect",
		"session.control.mode", "session.control.clear", "session.control.update",
		"session.control.delete", "session.control.hijack",
		"graphical.target.read",
		"graphical.target.manage",
		"graphical.session.attach",
	),
}

// AuthorizationProvider ports authorization.AuthorizationProvider — the
// pluggable authorization decision surface.
type AuthorizationProvider interface {
	CapabilitiesFor(p *Principal) Set
	HasCapability(p *Principal, capability string) bool
	IsAdmin(p *Principal) bool
	IsOwner(p *Principal, session *serverconfig.SessionDefinition) bool
	CanReadSession(p *Principal, session *serverconfig.SessionDefinition) bool
	CanReadRecording(p *Principal, session *serverconfig.SessionDefinition) bool
	CanCreateSession(p *Principal) bool
	CanMutateSession(p *Principal, session *serverconfig.SessionDefinition, action string) bool
	CanReadProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool
	CanMutateProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool
	ResolveBrowserRole(p *Principal, session *serverconfig.SessionDefinition) string
}

// LocalAuthorizationProvider ports authorization.LocalAuthorizationProvider —
// the standard RBAC implementation.
type LocalAuthorizationProvider struct{}

// CapabilitiesFor ports LocalAuthorizationProvider.capabilities_for.
func (LocalAuthorizationProvider) CapabilitiesFor(p *Principal) Set {
	roleCaps := NewSet()
	for role := range p.Roles {
		for cap := range RoleCapabilities[role] {
			roleCaps[cap] = struct{}{}
		}
	}
	if len(p.Scopes) > 0 && !p.Scopes.Has("*") {
		narrowed := NewSet()
		for cap := range roleCaps {
			if p.Scopes.Has(cap) {
				narrowed[cap] = struct{}{}
			}
		}
		return narrowed
	}
	return roleCaps
}

// HasCapability ports has_capability.
func (l LocalAuthorizationProvider) HasCapability(p *Principal, capability string) bool {
	return l.CapabilitiesFor(p).Has(capability)
}

// IsAdmin ports is_admin: a session-scoped admin grant is NOT a global admin.
func (LocalAuthorizationProvider) IsAdmin(p *Principal) bool {
	return p.Roles.Has("admin") && p.AdminSessionScope == nil
}

// isAdminForSession ports _is_admin_for_session.
func isAdminForSession(p *Principal, session *serverconfig.SessionDefinition) bool {
	if !p.Roles.Has("admin") {
		return false
	}
	return p.AdminSessionScope == nil || *p.AdminSessionScope == session.SessionID
}

// IsOwner ports is_owner.
func (LocalAuthorizationProvider) IsOwner(p *Principal, session *serverconfig.SessionDefinition) bool {
	return session.Owner != nil && *session.Owner == p.SubjectID && identity.Same(session.TenantID, p.TenantID)
}

// CanReadSession ports can_read_session.
func (l LocalAuthorizationProvider) CanReadSession(p *Principal, session *serverconfig.SessionDefinition) bool {
	if !l.HasCapability(p, "session.read") {
		return false
	}
	if isAdminForSession(p, session) || l.IsOwner(p, session) {
		return true
	}
	if strings.HasPrefix(p.SubjectID, "share:"+session.SessionID+":") {
		return true
	}
	switch session.Visibility {
	case "public":
		return true
	case "operator":
		return p.Roles.Has("operator")
	}
	return false
}

// CanReadRecording ports can_read_recording.
func (l LocalAuthorizationProvider) CanReadRecording(p *Principal, session *serverconfig.SessionDefinition) bool {
	return l.CanReadSession(p, session) && l.HasCapability(p, "session.recording.read")
}

// CanCreateSession ports can_create_session.
func (l LocalAuthorizationProvider) CanCreateSession(p *Principal) bool {
	return l.HasCapability(p, "session.control.create")
}

// CanMutateSession ports can_mutate_session.
func (l LocalAuthorizationProvider) CanMutateSession(p *Principal, session *serverconfig.SessionDefinition, action string) bool {
	if !l.HasCapability(p, action) {
		return false
	}
	if isAdminForSession(p, session) {
		return true
	}
	if session.Owner == nil {
		return false
	}
	return l.IsOwner(p, session)
}

// CanReadProfile ports can_read_profile.
func (l LocalAuthorizationProvider) CanReadProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	return profile.Owner == p.SubjectID || profile.Visibility == "shared" || l.IsAdmin(p)
}

// CanMutateProfile ports can_mutate_profile.
func (l LocalAuthorizationProvider) CanMutateProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	return profile.Owner == p.SubjectID || l.IsAdmin(p)
}

// ResolveBrowserRole ports resolve_browser_role.
func (l LocalAuthorizationProvider) ResolveBrowserRole(p *Principal, session *serverconfig.SessionDefinition) string {
	if !l.CanReadSession(p, session) {
		return "viewer"
	}
	if l.CanMutateSession(p, session, "session.control.hijack") {
		return "admin"
	}
	if p.Roles.Has("operator") || l.IsOwner(p, session) {
		return "operator"
	}
	return "viewer"
}

// AuthorizationService ports authorization.AuthorizationService — the
// pluggable gateway. It delegates to a provider (default: local RBAC).
type AuthorizationService struct {
	provider AuthorizationProvider
	// revocations holds the per-session share-viewer cutoffs; checked ahead of
	// the provider so no provider (or a public visibility) can readmit a
	// revoked viewer. Process-local, like the tunnel token store.
	revocations *shareViewerRevocations
}

// NewAuthorizationService builds a service backed by the local RBAC provider.
func NewAuthorizationService() *AuthorizationService {
	return NewAuthorizationServiceWith(LocalAuthorizationProvider{})
}

// NewAuthorizationServiceWith builds a service backed by a custom provider.
func NewAuthorizationServiceWith(provider AuthorizationProvider) *AuthorizationService {
	return &AuthorizationService{provider: provider, revocations: &shareViewerRevocations{}}
}

// Hearing is s for whoever has to know whether a no was one: unanswered is told each
// question that the provider gave no answer to, and that was therefore answered with the
// least.
func (s *AuthorizationService) Hearing(unanswered func(question string)) *AuthorizationService {
	heard := *s
	if webhook, asks := s.provider.(*WebhookAuthorizationProvider); asks {
		heard.provider = webhook.hearing(unanswered)
	}
	return &heard
}

// HasRole ports has_role — a direct role-membership check (never delegated).
func (s *AuthorizationService) HasRole(p *Principal, role string) bool { return p.Roles.Has(role) }

// judgeOf is who judges p by who they are. Nobody signed in when all there is is
// a tunnel link, which is no case for a policy engine: the local rules know nobody
// without a role.
func (s *AuthorizationService) judgeOf(p *Principal) AuthorizationProvider {
	if p.IsOnlyALink() {
		return LocalAuthorizationProvider{}
	}
	return s.provider
}

// identities is who the caller is at the terminal: the holder of his tunnel link,
// if he has one, and whoever signed in.
func identities(p *Principal) []*Principal {
	switch {
	case p == nil || p.Link == nil:
		return []*Principal{p}
	case p.IsOnlyALink():
		return []*Principal{p.Link}
	}
	return []*Principal{p.Link, signedIn(p)}
}

// signedIn is p without his tunnel link.
func signedIn(p *Principal) *Principal {
	alone := *p
	alone.Link = nil
	return &alone
}

// CapabilitiesFor delegates.
func (s *AuthorizationService) CapabilitiesFor(p *Principal) Set {
	return s.judgeOf(p).CapabilitiesFor(p)
}

// HasCapability delegates.
func (s *AuthorizationService) HasCapability(p *Principal, capability string) bool {
	return s.judgeOf(p).HasCapability(p, capability)
}

// IsAdmin delegates.
func (s *AuthorizationService) IsAdmin(p *Principal) bool { return s.judgeOf(p).IsAdmin(p) }

// CanUseConnector reports whether p may have to do with sessions of this kind at
// all. Some are for admins alone, whoever owns such a session and whatever its
// visibility, and no link opens one. It is asked ahead of the provider, like a
// revoked viewer's cutoff, so that none can let anybody else in.
func (s *AuthorizationService) CanUseConnector(p *Principal, connectorType string) bool {
	_, adminsOnly := serverconfig.AdminOnlyConnectorTypes[strings.TrimSpace(connectorType)]
	return !adminsOnly || !p.IsOnlyALink() && s.IsAdmin(p)
}

// CanSetUpConnector reports whether p may make a session of this kind or change what it
// connects to. Those that reach the machine of the server are for an admin of the whole
// server, who is of no tenant: by their own role, since no policy engine can let anybody
// else in, and not by a link.
func (s *AuthorizationService) CanSetUpConnector(p *Principal, connectorType string) bool {
	_, host := serverconfig.HostConnectorTypes[strings.TrimSpace(connectorType)]
	return !host || p.TenantID == nil && !p.IsOnlyALink() && LocalAuthorizationProvider{}.IsAdmin(p)
}

// isOf reports whether what belongs to tenant is of the tenant of p, who reaches
// nothing of another. It is asked ahead of the provider, so none can let anybody else
// in. Without a tenant, an admin is one of the whole server, and a grant that names one
// session is good for it, whichever tenant that is of; session is the one it is about,
// if it is one.
func (s *AuthorizationService) isOf(p *Principal, tenant *string, session *serverconfig.SessionDefinition) bool {
	if p.TenantID != nil || tenant == nil {
		return identity.Same(p.TenantID, tenant)
	}
	return session != nil && p.NamesSession(session.SessionID) || s.IsAdmin(p)
}

// Belongs reports whether the session is of the tenant of p, by who they are.
func (s *AuthorizationService) Belongs(p *Principal, session *serverconfig.SessionDefinition) bool {
	return s.isOf(p, session.TenantID, session)
}

// ProfileBelongs is Belongs for a connection profile.
func (s *AuthorizationService) ProfileBelongs(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	return s.isOf(p, profile.TenantID, nil)
}

// Reaches reports whether p is in the session's tenant, or holds a link to the session.
func (s *AuthorizationService) Reaches(p *Principal, session *serverconfig.SessionDefinition) bool {
	return slices.ContainsFunc(identities(p), func(one *Principal) bool { return s.Belongs(one, session) })
}

// CanKnowOf reports whether the session is there for p, who is told otherwise that
// there is none of that id.
func (s *AuthorizationService) CanKnowOf(p *Principal, session *serverconfig.SessionDefinition) bool {
	return session.Visibility == "public" || s.Reaches(p, session)
}

// mayDealWith reports whether p may have to do with the session other than by watching
// it.
func (s *AuthorizationService) mayDealWith(p *Principal, session *serverconfig.SessionDefinition) bool {
	return s.CanUseConnector(p, session.ConnectorType) && s.Belongs(p, session)
}

// IsOwner delegates.
func (s *AuthorizationService) IsOwner(p *Principal, session *serverconfig.SessionDefinition) bool {
	return s.mayDealWith(p, session) && s.judgeOf(p).IsOwner(p, session)
}

// CanReadSession reports whether p may see the session, by who they are or by a
// tunnel link; never a revoked share viewer. Whoever is not of its tenant may watch a
// public one.
func (s *AuthorizationService) CanReadSession(p *Principal, session *serverconfig.SessionDefinition) bool {
	return s.CanUseConnector(p, session.ConnectorType) && slices.ContainsFunc(identities(p), func(one *Principal) bool {
		return !s.ShareViewerRevoked(one, session.SessionID) &&
			(session.Visibility == "public" || s.Belongs(one, session)) && s.provider.CanReadSession(one, session)
	})
}

// CanReadSessionWithoutLink reports whether p may see the session by who they are
// alone.
func (s *AuthorizationService) CanReadSessionWithoutLink(p *Principal, session *serverconfig.SessionDefinition) bool {
	return !p.IsOnlyALink() && s.CanReadSession(signedIn(p), session)
}

// CanReadRecording is CanReadSession for what the session's recording holds, in which
// nobody of another tenant has a part.
func (s *AuthorizationService) CanReadRecording(p *Principal, session *serverconfig.SessionDefinition) bool {
	return s.CanUseConnector(p, session.ConnectorType) && slices.ContainsFunc(identities(p), func(one *Principal) bool {
		return !s.ShareViewerRevoked(one, session.SessionID) && s.Belongs(one, session) && s.provider.CanReadRecording(one, session)
	})
}

// CanCreateSession delegates.
func (s *AuthorizationService) CanCreateSession(p *Principal) bool {
	return s.judgeOf(p).CanCreateSession(p)
}

// CanMutateSession reports whether p may do action to the session, by who they
// are. A tunnel link counts for nothing here; see CanDriveSession.
func (s *AuthorizationService) CanMutateSession(p *Principal, session *serverconfig.SessionDefinition, action string) bool {
	return s.mayDealWith(p, session) && s.judgeOf(p).CanMutateSession(p, session, action)
}

// CanDriveSession reports whether p may do action at the session's terminal, by
// who they are or by a control link. For hijacking, typing and the input mode.
// Whatever outlives the link or is about the session itself is for
// CanMutateSession.
func (s *AuthorizationService) CanDriveSession(p *Principal, session *serverconfig.SessionDefinition, action string) bool {
	return s.CanUseConnector(p, session.ConnectorType) && slices.ContainsFunc(identities(p), func(one *Principal) bool {
		return s.Belongs(one, session) && s.provider.CanMutateSession(one, session, action)
	})
}

// CanReadProfile delegates.
func (s *AuthorizationService) CanReadProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	return s.CanUseConnector(p, profile.ConnectorType) && s.ProfileBelongs(p, profile) && s.judgeOf(p).CanReadProfile(p, profile)
}

// CanMutateProfile delegates.
func (s *AuthorizationService) CanMutateProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	return s.CanUseConnector(p, profile.ConnectorType) && s.ProfileBelongs(p, profile) && s.judgeOf(p).CanMutateProfile(p, profile)
}

// browserRoles are the roles of a browser, the least privileged first.
var browserRoles = []string{"viewer", "operator", "admin"}

// LowerRole reports whether one is a role of a browser with less than other has.
func LowerRole(one, other string) bool {
	return slices.Index(browserRoles, one) < slices.Index(browserRoles, other)
}

// BrowserRole is as what p gets the terminal of session, "" if they do not, and whether
// they are of another tenant and only there to watch.
//
// A worker that connected without a definition has a nil session, and no visibility to go
// by. Only a global admin may see it, unless adhocObservers opens it to everybody who is
// signed in. It is of no tenant, so whoever has one at most watches it. Port of
// SessionPolicyResolver.browser_role.
func (s *AuthorizationService) BrowserRole(p *Principal, session *serverconfig.SessionDefinition, adhocObservers bool) (role string, onlyWatches bool) {
	here := p.TenantID == nil
	switch {
	case session != nil && s.CanReadSession(p, session):
		return s.ResolveBrowserRole(p, session), !s.Reaches(p, session)
	case session != nil:
		return "", false
	case here && s.IsAdmin(p):
		return "admin", false
	case !adhocObservers:
		return "", false
	case here && p.Roles.Has("operator"):
		return "operator", false
	default:
		return "viewer", !here
	}
}

// ResolveBrowserRole is the highest role that p has by who they are or by a tunnel
// link. This is the SessionPolicyResolver.role_for entrypoint (policy.py wraps
// exactly this call).
func (s *AuthorizationService) ResolveBrowserRole(p *Principal, session *serverconfig.SessionDefinition) string {
	highest := 0
	if !s.CanUseConnector(p, session.ConnectorType) {
		return browserRoles[highest]
	}
	for _, one := range identities(p) {
		if s.Belongs(one, session) {
			highest = max(highest, slices.Index(browserRoles, s.provider.ResolveBrowserRole(one, session)))
		}
	}
	return browserRoles[highest]
}
