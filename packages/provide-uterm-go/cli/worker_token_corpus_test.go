//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"net/http"
	"os"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestWorkerTokenRefusalsCorpus replays security_identity_golden.json §
// worker_token_refusals: a token that is not ASCII is as wrong as any other.
func TestWorkerTokenRefusalsCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_identity_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Path, Presented string
			Status          int
		} `json:"worker_token_refusals"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	proof{ask: func(s *provenServer) any {
		for _, row := range corpus.Rows {
			latin1 := []byte{}
			for _, r := range row.Presented {
				latin1 = append(latin1, byte(r))
			}
			if _, status := s.dial(row.Path, http.Header{"Authorization": {"Bearer " + string(latin1)}}); status != row.Status {
				t.Errorf("%s with %q: %d, want %d", row.Path, row.Presented, status, row.Status)
			}
		}
		return nil
	}}.answer(t, document{})
}
