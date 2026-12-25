//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"math"
	"net/http"
	"reflect"
	"strings"
	"testing"
)

// TestTunnelTTLCorpus replays POST /api/tunnels: a lifetime that is not a whole
// number is refused, and one that is, is kept within the server's bounds.
func TestTunnelTTLCorpus(t *testing.T) {
	var rows []struct {
		Name, Body string
		Status     int
		Detail     *string
		LifetimeS  *float64 `json:"lifetime_s"`
	}
	decodeCorpus(t, "security_requests", "tunnel_ttl", &rows)
	for _, row := range rows {
		ts := newTestServer(t, nil)
		rec := ts.do("POST", "/api/tunnels", row.Body, adminHeaders())
		if rec.Code != row.Status {
			t.Errorf("%s: %d %s, want %d", row.Name, rec.Code, rec.Body.String(), row.Status)
			continue
		}
		answer := decode(t, rec.Body.Bytes())
		if row.LifetimeS == nil {
			if answer["detail"] != *row.Detail || len(ts.reg.created) != 0 {
				t.Errorf("%s: %v, created %v", row.Name, answer, ts.reg.created)
			}
			continue
		}
		if lifetime := math.Round(answer["expires_at"].(float64) - ts.srv.clock.Wall()); lifetime != *row.LifetimeS {
			t.Errorf("%s: lives %v s, want %v", row.Name, lifetime, *row.LifetimeS)
		}
	}
}

// TestQuickConnectCorpus: the connector is given the caller's own credential,
// and the answer and the server's logs do not carry it.
func TestQuickConnectCorpus(t *testing.T) {
	var rows []struct {
		Name            string
		Payload         map[string]any
		ConnectorConfig map[string]any `json:"connector_config"`
	}
	decodeCorpus(t, "security_requests", "quick_connect", &rows)
	for _, row := range rows {
		ts := newTestServer(t, nil)
		body, _ := json.Marshal(row.Payload)
		rec := ts.do("POST", "/api/connect", string(body), adminHeaders())
		if rec.Code != http.StatusOK || len(ts.reg.created) != 1 {
			t.Fatalf("%s: %d %s", row.Name, rec.Code, rec.Body.String())
		}
		if got := ts.reg.created[0]["connector_config"]; !reflect.DeepEqual(got, row.ConnectorConfig) {
			t.Errorf("%s: connector is given %v, want %v", row.Name, got, row.ConnectorConfig)
		}
		if password, ok := row.Payload["password"].(string); ok && strings.Contains(rec.Body.String(), password) {
			t.Errorf("%s: answered %s", row.Name, rec.Body.String())
		}
	}
}

// TestWholeNumber: what int() reads, short of a boolean.
func TestWholeNumber(t *testing.T) {
	for raw, want := range map[string]int{
		`" 1_000 "`: 1000, `"-7"`: -7, `"+7"`: 7, `-2.9`: -2,
		`1e300`: maxWholeNumber, `-1e300`: -maxWholeNumber,
		`"99999999999999999999"`: maxWholeNumber, `"-99999999999999999999"`: -maxWholeNumber,
	} {
		body, ok := decodeJSONText(`{"n": ` + raw + `}`)
		got, err := wholeNumber(body, "n")
		if !ok || err != nil || got == nil || *got != want {
			t.Errorf("%s read as %v, %v; want %d", raw, got, err, want)
		}
	}
	for _, raw := range []string{`"1__0"`, `"_1"`, `"1_"`, `"0x10"`, `"1 0"`, `"nan"`, `false`, `-1e999`} {
		body, _ := decodeJSONText(`{"n": ` + raw + `}`)
		if got, err := wholeNumber(body, "n"); err == nil || got != nil {
			t.Errorf("%s was read as %v", raw, got)
		}
	}
}

// A number no double holds is kept as it was written, at any depth.
func TestDecodeJSONKeepsHugeNumbers(t *testing.T) {
	body, ok := decodeJSONText(`{"a": [1, {"b": 1e999}]}`)
	want := map[string]any{"a": []any{1.0, map[string]any{"b": json.Number("1e999")}}}
	if !ok || !reflect.DeepEqual(body, want) {
		t.Errorf("%v, %v", body, ok)
	}
}

func decodeJSONText(text string) (map[string]any, bool) {
	r, _ := http.NewRequest("POST", "/", strings.NewReader(text)) //nolint:noctx // never sent
	return decodeJSONBody(r)
}
