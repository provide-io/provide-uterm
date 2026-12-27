//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"math"
	"net/http"
	"os"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestModeChangesCorpus replays security_requests_golden.json § mode_changes: what
// becomes of a session's mode and of the lease on it, whichever route changes it.
func TestModeChangesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_requests_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Method, Path, Before, Session, Hub string
			Body                               json.RawMessage
			Hijacked                           bool
			StillHijacked                      bool `json:"still_hijacked"`
		} `json:"mode_changes"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("mode_changes has no rows")
	}
	for _, row := range corpus.Rows {
		bundle, do := headerServer(t)
		if rec := do("POST", "/api/sessions", `{"session_id": "s1", "input_mode": "`+row.Before+`"}`); rec.Code != http.StatusOK {
			t.Fatalf("%d %s", rec.Code, rec.Body.String())
		}
		state := hub.NewWorkerTermState()
		state.WorkerWS, state.InputMode = stubWorkerWS{}, row.Before
		if row.Hijacked {
			state.HijackSession = &hub.HijackSession{HijackID: "h1", Owner: "alice", LeaseExpiresAt: math.Inf(1)}
		}
		bundle.hub.Registry.Put("s1", state)
		rec := do(row.Method, row.Path, string(row.Body))
		var answer struct {
			InputMode string `json:"input_mode"`
		}
		_ = json.Unmarshal(rec.Body.Bytes(), &answer)
		if rec.Code != http.StatusOK || answer.InputMode != row.Session || state.InputMode != row.Hub || (state.HijackSession != nil) != row.StillHijacked {
			t.Errorf("%+v: %d %s; the hub has mode %q, a lease %t", row, rec.Code, rec.Body, state.InputMode, state.HijackSession != nil)
		}
	}
}
