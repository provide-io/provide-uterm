//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"bytes"
	"encoding/json"
	"fmt"
	"log/slog"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestMaskedConnectorConfigCorpus replays what the reference prints of each
// quick-connect config.
func TestMaskedConnectorConfigCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_requests_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name            string
			ConnectorConfig map[string]any `json:"connector_config"`
			Shown           map[string]any
		} `json:"quick_connect"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("quick_connect has no rows")
	}
	for _, row := range corpus.Rows {
		if got := MaskedConnectorConfig(row.ConnectorConfig); !reflect.DeepEqual(got, row.Shown) {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Shown)
		}
	}
	for _, value := range []any{"ws://[broken/s?token=x", []any{"ws://h/?token=x"}} {
		if got := MaskedConnectorConfig(map[string]any{"url": value}); got["url"] != "***" {
			t.Errorf("url %v shown as %v", value, got["url"])
		}
	}
}

// However a definition is printed, the credentials in it are not.
func TestSessionDefinitionPrintsNoCredentials(t *testing.T) {
	const password = "super-secret-pw" // pragma: allowlist secret
	def := SessionDefinition{SessionID: "s1", ConnectorConfig: map[string]any{"password": password}}
	var log bytes.Buffer
	slog.New(slog.NewJSONHandler(&log, nil)).Info("m", "value", def, "pointer", &def)
	slog.New(slog.NewTextHandler(&log, nil)).Info("m", "value", def, "pointer", &def)
	for _, shown := range []string{
		fmt.Sprintf("%v", def), fmt.Sprintf("%+v", &def), fmt.Sprintf("%#v", def), fmt.Sprintf("%s", []any{def}), log.String(),
	} {
		if strings.Contains(shown, password) || !strings.Contains(shown, "***") || !strings.Contains(shown, "s1") {
			t.Errorf("printed as %s", shown)
		}
	}
	if def.ConnectorConfig["password"] != password { // pragma: allowlist secret
		t.Error("printing changed the definition")
	}
	stored, err := json.Marshal(def)
	if err != nil || !strings.Contains(string(stored), password) {
		t.Errorf("stored as %s, %v", stored, err)
	}
}
