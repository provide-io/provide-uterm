//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// TestTunnelDoorsCorpus replays tunnelinvites_golden § doors: when, and from where, the
// tokens of a tunnel let somebody in.
func TestTunnelDoorsCorpus(t *testing.T) {
	var corpus struct {
		Doors []struct {
			Name   string
			Stored struct {
				ExpiresAt any     `json:"expires_at"`
				IssuedIP  *string `json:"issued_ip"`
			}
			IPBinding bool `json:"ip_binding"`
			Address   *string
			Now       float64
			LetIn     map[string]bool `json:"let_in"`
		}
	}
	sharedcorpus.Read(t, "tunnelinvites", &corpus)
	everyWorkers := "the-token-of-every-worker"
	for _, row := range corpus.Doors {
		expires, isTime := row.Stored.ExpiresAt.(float64)
		if !isTime {
			continue // every tunnel has a time here, as it has at the reference unless its store is tampered with
		}
		clock := hub.NewManualClock(row.Now)
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			cfg.Tunnel.IPBinding = row.IPBinding
			deps.Clock = clock
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: clock, WorkerToken: &everyWorkers})
		})
		ts.srv.deps.TunnelStore.PutToken("sess-1", tunnel.TokenRecord{
			WorkerTokenHash: tunnel.HashToken("worker"), ShareTokenHash: tunnel.HashToken("share"),
			ControlTokenHash: tunnel.HashToken("control"), ExpiresAt: expires, IssuedIP: row.Stored.IssuedIP,
		})
		request := func(path, header, value string) *http.Request {
			r := httptest.NewRequest(http.MethodGet, path, nil)
			r.RemoteAddr = ""
			if row.Address != nil {
				r.RemoteAddr = *row.Address + ":50000"
			}
			r.Header.Set(header, value)
			return r
		}
		agent := func(token string) bool {
			_, in := ts.srv.tunnelWorkerAuthorized(request("/tunnel/sess-1", "Authorization", "Bearer "+token), "sess-1")
			return in
		}
		guest := func(token string) bool {
			return ts.srv.resolveShareprincipal(request("/ws/browser/sess-1/term", "Cookie", "uterm_tunnel_sess-1="+token)) != nil
		}
		sharedcorpus.Same(t, row.Name, map[string]bool{
			"worker": agent("worker"), "share": guest("share"), "control": guest("control"), "global": agent(everyWorkers),
		}, row.LetIn)
	}
}
