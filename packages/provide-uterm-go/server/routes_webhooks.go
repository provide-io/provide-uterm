//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"errors"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// registerWebhookRoutes wires the session-webhook routes. Port of webhooks.py.
// When no WebhookManager is configured every route returns 503 (matching the
// Python "webhook manager not available" branch).
func (s *Server) registerWebhookRoutes(mux *routetable.Table) {
	mux.HandleFunc("POST /api/sessions/{session_id}/webhooks", s.shared(s.handleRegisterWebhook))
	mux.HandleFunc("GET /api/sessions/{session_id}/webhooks", s.shared(s.handleListWebhooks))
	mux.HandleFunc("DELETE /api/sessions/{session_id}/webhooks/{webhook_id}", s.shared(s.handleUnregisterWebhook))
}

// webhookGate returns the session of the request if the caller may change it and
// there is a webhook manager; otherwise it has answered, and ok is false.
func (s *Server) webhookGate(w http.ResponseWriter, r *http.Request) (string, *serverconfig.SessionDefinition, bool) {
	id, def, ok := s.gatedSession(w, r, "session.control.update")
	if !ok {
		return "", nil, false
	}
	if s.deps.Webhooks == nil {
		detailError(w, http.StatusServiceUnavailable, "webhook manager not available")
		return "", nil, false
	}
	return id, def, true
}

func (s *Server) handleRegisterWebhook(w http.ResponseWriter, r *http.Request) {
	id, def, ok := s.webhookGate(w, r)
	if !ok {
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	url := stringField(body, "url")
	if url == "" {
		detailError(w, http.StatusUnprocessableEntity, "url is required")
		return
	}
	if err := s.deps.Webhooks.ValidateURL(url); err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	var eventTypes []string
	if raw := body["event_types"]; raw != nil {
		if eventTypes = eventTypeNames(raw); eventTypes == nil {
			detailError(w, http.StatusUnprocessableEntity, "event_types must be a list of event types")
			return
		}
	}
	pattern, isText := body["pattern"].(string)
	if !isText && body["pattern"] != nil {
		detailError(w, http.StatusUnprocessableEntity, "invalid pattern: not a string")
		return
	}
	if pattern != "" {
		if err := s.deps.Webhooks.ValidatePattern(pattern); err != nil {
			detailError(w, http.StatusUnprocessableEntity, err.Error())
			return
		}
	}
	// The endpoint reads the session as whoever registers it may.
	var filter *string
	if pattern != "" {
		filter = &pattern
	}
	view, err := s.deps.Hub.Router.EventView(r.Context(), id, s.readerOf(r, id), filter)
	if err != nil {
		s.withholdEvents(w, id, err)
		return
	}
	cfg, err := s.deps.Webhooks.Register(id, url, eventTypes, pattern, stringField(body, "secret"), view)
	if errors.Is(err, hub.ErrTooManyWatchers) {
		detailError(w, http.StatusTooManyRequests, err.Error())
		return
	}
	if err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	// Looking up the address took time. If the session was deleted meanwhile,
	// nothing else removes this webhook, and the name may be another's by now.
	if now, exists := s.deps.Registry.GetDefinition(r.Context(), id); !exists || !now.CreatedAt.Equal(def.CreatedAt) {
		s.deps.Webhooks.Unregister(stringField(cfg, "webhook_id"))
		detailError(w, http.StatusNotFound, "unknown session: "+id)
		return
	}
	writeJSON(w, http.StatusOK, cfg)
}

func (s *Server) handleListWebhooks(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.webhookGate(w, r)
	if !ok {
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"webhooks": s.deps.Webhooks.ListWebhooks(id)})
}

func (s *Server) handleUnregisterWebhook(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.webhookGate(w, r)
	if !ok {
		return
	}
	webhookID := r.PathValue("webhook_id")
	cfg, found := s.deps.Webhooks.GetWebhook(webhookID)
	if !found || stringField(cfg, "session_id") != id {
		detailError(w, http.StatusNotFound, "unknown webhook: "+webhookID)
		return
	}
	s.deps.Webhooks.Unregister(webhookID)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "webhook_id": webhookID})
}

// eventTypeNames returns the names in raw, or nil if it is not a list of names. An
// empty one is none, too: no event would ever reach the webhook.
func eventTypeNames(raw any) []string {
	list, _ := raw.([]any)
	var names []string
	for _, one := range list {
		name, _ := one.(string)
		if name == "" {
			return nil
		}
		names = append(names, name)
	}
	return names
}
