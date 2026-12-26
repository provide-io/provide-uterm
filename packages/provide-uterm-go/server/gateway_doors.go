//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"net/http"
	"net/url"
	"slices"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/memory"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaylogin"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// openGateways lets people in through the configured SSH gateways, if there are any. Port
// of app.gateways._build_gateway_logins.
func (s *Server) openGateways() error {
	auth := &s.cfg.Auth
	if len(auth.Gateways) == 0 {
		return nil
	}
	plane := s.deps.ControlPlane
	if plane == nil {
		plane = memory.New(controlplane.Config{Backend: controlplane.BackendMemory})
	}
	buckets := map[string]*hub.TokenBucket{}
	for _, gateway := range auth.Gateways {
		buckets[gateway.ID] = hub.NewTokenBucket(gatewaylogin.LookupsPerS, nil, s.clock)
	}
	logins, err := gatewaylogin.New(gatewaylogin.Config{
		Gateways:         auth.Gateways,
		ClockSkewSeconds: auth.ClockSkewSeconds,
		PublicBaseURL:    s.cfg.Server.PublicBaseURL,
		Keys:             gatewaylogin.NewKeys(plane, auth.SSHKeyMaxIdleDays, s.clock.Wall),
		Clock:            s.clock.Wall,
		Allow:            func(gateway string) bool { return buckets[gateway].Allow() },
		SessionTenant:    s.sessionTenant,
		Record:           s.deps.Audit.Record,
		Logger:           s.logger,
	})
	s.logins = logins
	return err
}

// registerGatewayRoutes wires what only a server with SSH gateways has: their doors, and
// where people register their keys.
func (s *Server) registerGatewayRoutes(mux *routetable.Table) {
	if s.logins == nil {
		return
	}
	mux.HandleFunc("POST /api/gateway/key", s.authenticated(s.behindAPass(s.handleGatewayKey)))
	mux.HandleFunc("GET /api/gateway/sessions", s.authenticated(s.behindAPass(s.handleGatewaySessions)))
	mux.HandleFunc("GET /api/ssh-keys", s.authenticated(s.handleListSSHKeys))
	mux.HandleFunc("POST /api/ssh-keys", s.authenticated(s.handleAddSSHKey))
	mux.HandleFunc("DELETE /api/ssh-keys/{fingerprint...}", s.authenticated(s.handleRemoveSSHKey))
	page := s.cfg.UI.PagesPrefix() + "/ssh-keys"
	mux.HandleFunc("GET "+page, s.authenticated(s.handleSSHKeysPage))
	if page != gatewaypass.KeysPage {
		// Where every gateway says it is. Relative, so that it holds behind a proxy that
		// serves this below a path.
		mux.HandleFunc("GET "+gatewaypass.KeysPage, s.authenticated(func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Location", ".."+page)
			w.WriteHeader(http.StatusTemporaryRedirect)
		}))
	}
}

// wholeFingerprints has the mux take a fingerprint as one part of a path, whatever
// slashes are in it: it would send away whoever asks for one with two in a row.
func wholeFingerprints(next http.Handler) http.Handler {
	const prefix = "/api/ssh-keys/"
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if fingerprint, ok := strings.CutPrefix(r.URL.Path, prefix); ok {
			r.URL.RawPath = prefix + url.PathEscape(fingerprint)
		}
		next.ServeHTTP(w, r)
	})
}

// carriesPass reports whether r is to be judged by the pass of a gateway, and by nothing
// else it brings.
func (s *Server) carriesPass(r *http.Request) bool {
	return s.logins != nil && gatewaypass.Carries(r.Header.Values("Authorization"))
}

// admit judges the pass that r carries. ok is false if it is no good, or r is away from
// the doors; then it has been answered. login is nil at the door for a key, for one that
// opens nothing. Port of app.gateways.admit_through_gateway.
func (s *Server) admit(w http.ResponseWriter, r *http.Request) (login *gatewaylogin.Login, ok bool) {
	_, cookie := r.Header["Cookie"]
	login, err := s.logins.Admit(r.Context(), gatewaylogin.Knock{
		Authorization:    r.Header.Values("Authorization"),
		OtherCredentials: cookie || hasAPIKey(r),
		Door:             gatewaylogin.DoorOf(isWSUpgrade(r), r.Method, r.URL.Path),
		Peer:             sourceIP(r),
	})
	if err == nil {
		return login, true
	}
	var refused gatewaylogin.RefusedError
	if !errors.As(err, &refused) {
		s.logger.Error("gateway_login_failed", "error", err)
		detailError(w, http.StatusInternalServerError, "Internal Server Error")
		return nil, false
	}
	s.logger.Info("gateway_login_refused", "status", refused.Status)
	metric := "auth_failures_http_total"
	if isWSUpgrade(r) {
		metric = "auth_failures_ws_total"
	}
	s.metrics.Inc(metric, 1)
	detailError(w, refused.Status, map[int]string{
		http.StatusUnauthorized:       "authentication required",
		http.StatusTooManyRequests:    "too many requests",
		http.StatusServiceUnavailable: "the server has just started: try again in a moment",
	}[refused.Status])
	return nil, false
}

// withLogin attaches a judged pass, and who came with it if that is somebody.
func withLogin(ctx context.Context, login *gatewaylogin.Login) context.Context {
	ctx = context.WithValue(ctx, ctxKeyLogin, login)
	if login == nil {
		return ctx
	}
	return withPrincipal(ctx, login.Principal())
}

// behindAPass refuses whoever came without a pass, signed in or not.
func (s *Server) behindAPass(next func(http.ResponseWriter, *http.Request, *gatewaylogin.Login)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		login, came := r.Context().Value(ctxKeyLogin).(*gatewaylogin.Login)
		if !came {
			detailError(w, http.StatusUnauthorized, "authentication required")
			return
		}
		next(w, r, login)
	}
}

// followSignIn lets the SSH keys of whoever just signed in follow them.
func (s *Server) followSignIn(r *http.Request, p *serverauth.Principal) {
	// An API key is no sign-in, whatever name an identity provider gives its holder.
	if s.logins == nil || hasAPIKey(r) {
		return
	}
	if err := s.logins.Keys.SignedIn(r.Context(), p); err != nil {
		// Their request goes on. The next one tries again.
		s.logger.Error("ssh_keys_sign_in_failed", "error", err)
	}
}

func hasAPIKey(r *http.Request) bool {
	_, has := r.Header["X-Api-Key"]
	return has
}

// handleGatewayKey says whether the key would open anything now.
func (s *Server) handleGatewayKey(w http.ResponseWriter, _ *http.Request, login *gatewaylogin.Login) {
	writeJSON(w, http.StatusOK, map[string]any{"known": login != nil})
}

// handleGatewaySessions says who the person is, and the sessions they may open.
func (s *Server) handleGatewaySessions(w http.ResponseWriter, r *http.Request, login *gatewaylogin.Login) {
	type session struct {
		SessionID   string `json:"session_id"`
		DisplayName string `json:"display_name"`
	}
	p, sessions := principalOf(r), []session{}
	for _, item := range s.deps.Registry.ListWithDefinitions(r.Context()) {
		if item.Definition != nil && s.deps.Authz.CanReadSession(p, item.Definition) {
			sessions = append(sessions, session{item.Definition.SessionID, item.Definition.DisplayName})
		}
	}
	slices.SortFunc(sessions, func(one, other session) int { return strings.Compare(one.SessionID, other.SessionID) })
	writeJSON(w, http.StatusOK, map[string]any{"subject": p.SubjectID, "role": login.Role, "sessions": sessions})
}
