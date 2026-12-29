//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestOwnerChangesCorpus replays reports_golden.json § owner_changes: who gives a
// session to whom is in the audit log.
func TestOwnerChangesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "reports_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Body    document
			Records []document
			Status  int
		} `json:"owner_changes"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		file := filepath.Join(t.TempDir(), "audit.log")
		proof{ask: func(s *provenServer) any {
			answer := s.do(ask{method: http.MethodPatch, path: sessionsPath + "/s1", body: row.Body, claims: document{"sub": "root", "roles": "admin"}})
			records := []document{}
			log, _ := os.ReadFile(file)
			for line := range strings.Lines(string(log)) {
				var record document
				if err := json.Unmarshal([]byte(line), &record); err != nil {
					t.Fatal(err)
				}
				if record["action"] == "auth.success" {
					continue // of the login, which the rows leave out
				}
				records = append(records, document{"action": record["action"], "detail": record["detail"],
					"principal": record["principal"], "session_id": record["session_id"],
					"tenant_id": record["tenant_id"], "session_tenant_id": record["session_tenant_id"]})
			}
			if answer.status != row.Status || !reflect.DeepEqual(records, row.Records) {
				t.Errorf("%v: %d and %v, want %d and %v", row.Body, answer.status, records, row.Status, row.Records)
			}
			return nil
		}}.answer(t, document{
			"audit":    document{"chain_enabled": true, "chain_file": file},
			"sessions": []any{document{"session_id": "s1", "connector_type": "shell", "auto_start": false, "owner": "ada"}},
		})
	}
}
