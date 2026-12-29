//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"testing"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// TestWorkerAdmissionCorpus: who may register as a worker and as a tunnel agent
// (security_identity § worker_admission). To be signed in is no reason to let
// anybody in, or to keep anybody out.
func TestWorkerAdmissionCorpus(t *testing.T) {
	var rows []struct {
		HubToken    *string `json:"hub_token"`
		Allowed     bool    `json:"allow_workers_without_token"`
		TunnelToken *string `json:"tunnel_token"`
		Presented   *string `json:"presented"`
		Worker      bool    `json:"worker"`
		Tunnel      bool    `json:"tunnel"`
	}
	decodeCorpus(t, "security_identity", "worker_admission", &rows)
	for i, row := range rows {
		ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{
				Clock: deps.Clock, Logger: deps.Logger, WorkerToken: row.HubToken, AllowWorkersWithoutToken: row.Allowed,
			})
			deps.TunnelStore = tunnel.NewMemStore()
			if row.TunnelToken != nil {
				deps.TunnelStore.PutToken("w1", tunnel.TokenRecord{WorkerTokenHash: tunnel.HashToken(*row.TunnelToken), ExpiresAt: 1e12})
			}
		})
		base, stop := wsServer(t, ts)
		for path, admitted := range map[string]bool{"/ws/worker/w1/term": row.Worker, "/tunnel/w1": row.Tunnel} {
			for _, subject := range []string{"", "alice"} {
				headers := http.Header{}
				if subject != "" {
					headers = http.Header{"X-Subject": {subject}, "X-Role": {"admin"}}
				}
				if row.Presented != nil {
					headers.Set("Authorization", "Bearer "+*row.Presented)
				}
				conn, resp, err := websocket.Dial(t.Context(), base+path, &websocket.DialOptions{HTTPHeader: headers})
				if conn != nil {
					_ = conn.CloseNow()
				}
				if (err == nil) != admitted || (!admitted && (resp == nil || resp.StatusCode != http.StatusUnauthorized)) {
					t.Errorf("row %d, %s as %q: admitted %v, want %v (%v)", i, path, subject, err == nil, admitted, err)
				}
			}
		}
		stop()
	}
}
