//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"testing"
)

// securityCorpus decodes one section of a security_*_golden.json corpus,
// recorded from the reference beside the TypeScript port.
func securityCorpus(t *testing.T, name, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_" + name + "_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], into); err != nil {
		t.Fatalf("%s: %v", section, err)
	}
	if reflect.ValueOf(into).Elem().Len() == 0 {
		t.Fatalf("%s has no rows", section)
	}
}

// TestWebhookSpawnAllowCorpus: only the JSON literal true lets an agent spawn.
func TestWebhookSpawnAllowCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		Body    string
		Allowed bool
	}
	securityCorpus(t, "identity", "webhook_allow", &rows)
	for _, row := range rows {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(row.Body))
		}))
		got := NewWebhookAgentSpawnPolicyGate(srv.URL, "", 2).InterceptSpawn(context.Background(), "a", "c", nil)
		srv.Close()
		if got != row.Allowed {
			t.Errorf("%s: %s allowed = %v", row.Name, row.Body, got)
		}
	}
}
