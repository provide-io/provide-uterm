//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"net/http"
	"testing"
)

// A session that is deleted takes its console along, and whoever watches it is told.
func TestADeletedSessionLeavesNoConsole(t *testing.T) {
	left := proof{ask: func(s *provenServer) any {
		s.worker("one")
		admin := document{"roles": "admin", "tenant_id": "acme"}
		attached := s.do(ask{path: "/worker/one/gui/attach", claims: admin, body: document{"target_id": "screen"}})
		over, stop := s.hub.Registry.UntilSessionEnds("one")
		defer stop()
		if attached.status != http.StatusOK || s.hub.Registry.Console("one") == nil {
			t.Fatalf("%+v", attached)
		}
		if gone := s.do(ask{method: http.MethodDelete, path: "/api/sessions/one"}); gone.status != http.StatusOK {
			t.Fatalf("%+v", gone)
		}
		select {
		case <-over:
		default:
			t.Error("nobody is told")
		}
		return s.hub.Registry.Console("one") != nil
	}}.answer(t, document{
		"sessions": []any{document{"session_id": "one", "tenant_id": "acme", "connector_type": "shell", "auto_start": false}},
		"graphical_targets": []any{document{"target_id": "screen", "tenant_id": "acme", "protocol": "memory",
			"width": 8, "height": 8}},
	})
	if left != false {
		t.Errorf("the console is left: %v", left)
	}
}
