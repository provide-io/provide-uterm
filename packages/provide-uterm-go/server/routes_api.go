//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
)

// registerAPIRoutes wires the /api/metrics endpoints. Port of api.py.
func (s *Server) registerAPIRoutes(mux *routetable.Table) {
	mux.HandleFunc("GET /api/metrics", s.authenticated(s.handleMetrics))
	mux.HandleFunc("GET /api/metrics/prometheus", s.authenticated(s.handleMetricsPrometheus))
	mux.HandleFunc("POST /api/pam-events", s.authenticated(s.handlePamEvent))
}

// handleMetrics returns the JSON counter map.
func (s *Server) handleMetrics(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, map[string]any{"metrics": s.metrics.Snapshot()})
}

// handleMetricsPrometheus returns the Prometheus text exposition.
func (s *Server) handleMetricsPrometheus(w http.ResponseWriter, _ *http.Request) {
	w.Header().Set("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
	w.WriteHeader(http.StatusOK)
	_, _ = w.Write([]byte(s.metrics.Prometheus()))
}
