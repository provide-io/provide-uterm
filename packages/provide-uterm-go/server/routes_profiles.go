//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"crypto/rand"
	"encoding/hex"
	"errors"
	"net/http"
	"slices"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// registerProfileRoutes wires the /api/profiles routes. Port of profiles.py.
func (s *Server) registerProfileRoutes(mux *routetable.Table) {
	mux.HandleFunc("GET /api/profiles", s.authenticated(s.handleListProfiles))
	mux.HandleFunc("POST /api/profiles", s.authenticated(s.handleCreateProfile))
	mux.HandleFunc("GET /api/profiles/{profile_id}", s.shared(s.handleGetProfile))
	mux.HandleFunc("PUT /api/profiles/{profile_id}", s.shared(s.handleUpdateProfile))
	mux.HandleFunc("DELETE /api/profiles/{profile_id}", s.shared(s.handleDeleteProfile))
	mux.HandleFunc("POST /api/profiles/{profile_id}/connect", s.shared(s.handleConnectProfile))
}

// profilesEnabled writes 503 and returns false when no store is configured.
func (s *Server) profilesEnabled(w http.ResponseWriter) bool {
	if s.deps.Profiles == nil {
		detailError(w, http.StatusServiceUnavailable, "profile store not available")
		return false
	}
	return true
}

// namedProfile loads the profile r names, or answers why not and returns
// ok=false.
func (s *Server) namedProfile(w http.ResponseWriter, r *http.Request) (profile *serverconfig.ConnectionProfile, ok bool) {
	id := r.PathValue("profile_id")
	if !s.profilesEnabled(w) {
		return nil, false
	}
	profile, err := s.deps.Profiles.GetProfile(id)
	if err != nil {
		s.profileError(w, err)
		return nil, false
	}
	if profile == nil || !s.deps.Authz.ProfileBelongs(principalOf(r), profile) {
		detailError(w, http.StatusNotFound, "unknown profile: "+id)
		return nil, false
	}
	return profile, true
}

// profileError answers a 422 that says what is wrong with an invalid profile,
// and hides anything else the store reports behind a 500.
func (s *Server) profileError(w http.ResponseWriter, err error) {
	var invalid *serverconfig.InvalidProfileError
	if errors.As(err, &invalid) {
		detailError(w, http.StatusUnprocessableEntity, invalid.Reason)
		return
	}
	s.hideError(w, detailError, http.StatusInternalServerError, profilesFailed, "profile_store_failed", err)
}

func (s *Server) handleListProfiles(w http.ResponseWriter, r *http.Request) {
	if !s.profilesEnabled(w) {
		return
	}
	p := principalOf(r)
	owner := &p.SubjectID
	if s.deps.Authz.IsAdmin(p) {
		owner = nil
	}
	profiles, err := s.deps.Profiles.ListProfiles(owner)
	if err != nil {
		s.profileError(w, err)
		return
	}
	profiles = slices.DeleteFunc(profiles, func(one serverconfig.ConnectionProfile) bool {
		return !s.deps.Authz.CanUseConnector(p, one.ConnectorType) || !s.deps.Authz.ProfileBelongs(p, &one)
	})
	writeJSON(w, http.StatusOK, profiles)
}

func (s *Server) handleGetProfile(w http.ResponseWriter, r *http.Request) {
	profile, ok := s.namedProfile(w, r)
	if !ok {
		return
	}
	if !s.deps.Authz.CanReadProfile(principalOf(r), profile) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	writeJSON(w, http.StatusOK, profile)
}

func (s *Server) handleCreateProfile(w http.ResponseWriter, r *http.Request) {
	if !s.profilesEnabled(w) {
		return
	}
	p := principalOf(r)
	if !s.deps.Authz.CanCreateSession(p) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	if !s.deps.Authz.CanUseConnector(p, stringField(body, "connector_type")) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	if refusesTenant(w, body) || !s.mayRunPrograms(w, p, stringField(body, "connector_type")) {
		return
	}
	// Zero, blank and false all mean no port was given, as in the reference.
	var port *int
	if given := body["port"]; given != "" && given != false {
		var err error
		if port, err = wholeNumber(body, "port"); err != nil {
			detailError(w, http.StatusUnprocessableEntity, err.Error())
			return
		}
		if port != nil && *port == 0 {
			port = nil
		}
	}
	now := s.clock.Wall()
	profile := serverconfig.ConnectionProfile{
		ProfileID:        "profile-" + randHex(12),
		Owner:            p.SubjectID,
		TenantID:         p.TenantID,
		Name:             strDefault(strings.TrimSpace(stringField(body, "name")), "Unnamed"),
		ConnectorType:    strDefault(stringField(body, "connector_type"), "ssh"),
		Host:             optString(strings.TrimSpace(stringField(body, "host"))),
		Port:             port,
		Username:         optString(strings.TrimSpace(stringField(body, "username"))),
		Tags:             stringList(body["tags"]),
		InputMode:        strDefault(stringField(body, "input_mode"), "open"),
		RecordingEnabled: boolField(body, "recording_enabled", false),
		Visibility:       strDefault(stringField(body, "visibility"), "private"),
		CreatedAt:        now,
		UpdatedAt:        now,
	}
	created, err := s.deps.Profiles.CreateProfile(profile)
	if err != nil {
		s.profileError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, created)
}

func (s *Server) handleUpdateProfile(w http.ResponseWriter, r *http.Request) {
	profile, ok := s.namedProfile(w, r)
	if !ok {
		return
	}
	if !s.deps.Authz.CanMutateProfile(principalOf(r), profile) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	if refusesTenant(w, body) || !s.mayRunPrograms(w, principalOf(r), profile.ConnectorType) {
		return
	}
	port, perr := wholeNumber(body, "port")
	if perr != nil {
		detailError(w, http.StatusUnprocessableEntity, perr.Error())
		return
	}
	updates := allowedProfileUpdates(body)
	if port != nil {
		updates["port"] = *port
	}
	updated, uerr := s.deps.Profiles.UpdateProfile(profile.ProfileID, updates)
	if uerr != nil {
		s.profileError(w, uerr)
		return
	}
	if updated == nil {
		detailError(w, http.StatusNotFound, "unknown profile: "+profile.ProfileID)
		return
	}
	writeJSON(w, http.StatusOK, updated)
}

func (s *Server) handleDeleteProfile(w http.ResponseWriter, r *http.Request) {
	profile, ok := s.namedProfile(w, r)
	if !ok {
		return
	}
	if !s.deps.Authz.CanMutateProfile(principalOf(r), profile) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	if _, err := s.deps.Profiles.DeleteProfile(profile.ProfileID); err != nil {
		s.profileError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}

func (s *Server) handleConnectProfile(w http.ResponseWriter, r *http.Request) {
	profile, ok := s.namedProfile(w, r)
	if !ok {
		return
	}
	p := principalOf(r)
	if !s.deps.Authz.CanReadProfile(p, profile) || !s.deps.Authz.CanCreateSession(p) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	if refusesTenant(w, body) || !s.mayRunPrograms(w, p, profile.ConnectorType) {
		return
	}
	connectorConfig := map[string]any{}
	if profile.Host != nil {
		connectorConfig["host"] = *profile.Host
	}
	if profile.Port != nil {
		connectorConfig["port"] = *profile.Port
	}
	if profile.Username != nil {
		connectorConfig["username"] = *profile.Username
	}
	if pw := stringField(body, "password"); pw != "" {
		connectorConfig["password"] = pw // pragma: allowlist secret
	}
	sessionID := "connect-" + randHex(12)
	payload := map[string]any{
		"session_id":        sessionID,
		"display_name":      profile.Name,
		"connector_type":    profile.ConnectorType,
		"connector_config":  connectorConfig,
		"input_mode":        profile.InputMode,
		"owner":             p.SubjectID,
		"tenant_id":         nullable(p.TenantID),
		"visibility":        "private",
		"auto_start":        true,
		"ephemeral":         true,
		"tags":              profile.Tags,
		"recording_enabled": profile.RecordingEnabled,
	}
	st, cerr := s.deps.Registry.CreateSession(r.Context(), payload)
	if cerr != nil {
		s.writeCreateError(w, cerr)
		return
	}
	writeJSON(w, http.StatusOK, s.sessionConnectResponse(st))
}

// sessionConnected is the answer of quick connect and of a profile's connect: the
// created session's status and the address of its page.
type sessionConnected struct {
	URL string `json:"url"`
	*SessionStatus
}

func (s *Server) sessionConnectResponse(st *SessionStatus) sessionConnected {
	return sessionConnected{URL: s.cfg.UI.PagesPrefix() + "/session/" + st.SessionID, SessionStatus: st}
}

// allowedProfileUpdates filters a PUT body to the profile update allow-list.
func allowedProfileUpdates(body map[string]any) map[string]any {
	updates := map[string]any{}
	for _, k := range []string{"name", "host", "port", "username", "tags", "input_mode", "recording_enabled", "visibility"} {
		if v, ok := body[k]; ok {
			updates[k] = v
		}
	}
	return updates
}

func randHex(n int) string {
	b := make([]byte, (n+1)/2)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)[:n]
}

func strDefault(v, def string) string {
	if v == "" {
		return def
	}
	return v
}

func optString(v string) *string {
	if v == "" {
		return nil
	}
	return &v
}

func stringList(v any) []string {
	list, ok := v.([]any)
	if !ok {
		return []string{}
	}
	out := make([]string, 0, len(list))
	for _, item := range list {
		if sv := strings.TrimSpace(screen.PyStr(item)); sv != "" {
			out = append(out, sv)
		}
	}
	return out
}
