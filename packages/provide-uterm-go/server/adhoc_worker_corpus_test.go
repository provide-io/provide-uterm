//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// TestAdhocWorkerCorpus: a worker with no session definition is open to a global
// admin, and to others only where the operator lets them observe
// (security_identity § adhoc_worker). A refused handshake is the reference's
// close 1008 before the upgrade.
func TestAdhocWorkerCorpus(t *testing.T) {
	var rows []struct {
		Observers         bool
		Role              string
		AdminSessionScope *string `json:"admin_session_scope"`
		BrowserRole       *string `json:"browser_role"`
	}
	decodeCorpus(t, "security_identity", "adhoc_worker", &rows)
	for _, row := range rows {
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, _ *Deps) {
			cfg.Auth.AllowAdhocBrowserObservers = row.Observers
		})
		if _, err := ts.hub.RegisterWorker(context.Background(), "w1", &fakeWorkerWS{}); err != nil {
			t.Fatal(err)
		}
		base, stop := wsServer(t, ts)
		headers := http.Header{"X-Subject": {"alice"}, "X-Role": {row.Role}}
		scope := ""
		if row.AdminSessionScope != nil {
			scope = *row.AdminSessionScope
			headers.Set("X-Admin-Session-Scope", scope)
		}
		if row.BrowserRole == nil {
			conn, resp, err := websocket.Dial(t.Context(), base+"/ws/browser/w1/term", &websocket.DialOptions{HTTPHeader: headers})
			if err == nil {
				_ = conn.CloseNow()
			}
			if err == nil || resp == nil || resp.StatusCode != http.StatusForbidden {
				t.Errorf("%s scoped %q, observers %v: let in", row.Role, scope, row.Observers)
			}
		} else {
			browser := dialBrowserWithHeaders(t, t.Context(), base+"/ws/browser/w1/term", headers)
			if hello := browser.waitFrame(t, "hello", 5*time.Second); hello["role"] != *row.BrowserRole {
				t.Errorf("%s scoped %q, observers %v: is %v, want %s", row.Role, scope, row.Observers, hello["role"], *row.BrowserRole)
			}
			_ = browser.conn.CloseNow()
		}
		stop()
	}
}
