//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"errors"
	"math"
	"net/http"
	"reflect"
	"slices"
	"strings"
	"testing"
	"testing/iotest"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fanout"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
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

// Python's json reads numbers JSON does not have; the field that holds one is
// refused by name, and text that only looks like one is left alone.
func TestDecodeJSONReadsNonFiniteNumbers(t *testing.T) {
	body, ok := decodeJSONText(`{"a": [NaN, -Infinity, Infinity], "say \"NaN\"": "Infinity"}`)
	past := json.Number("1e999")
	want := map[string]any{"a": []any{past, past, past}, `say "NaN"`: "Infinity"}
	if !ok || !reflect.DeepEqual(body, want) {
		t.Errorf("%v, %v", body, ok)
	}
	r, _ := http.NewRequest("POST", "/", iotest.ErrReader(errors.New("gone"))) //nolint:noctx // never sent
	if body, ok := decodeJSONBody(r); ok || body != nil {
		t.Errorf("a body cut short: %v, %v", body, ok)
	}
}

func decodeJSONText(text string) (map[string]any, bool) {
	r, _ := http.NewRequest("POST", "/", strings.NewReader(text)) //nolint:noctx // never sent
	return decodeJSONBody(r)
}

func profileServer(t *testing.T) *testServer {
	t.Helper()
	return newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Profiles = serverconfig.NewFileProfileStore(t.TempDir())
	})
}

// TestUnusableRequestsCorpus replays the requests this package itself refuses;
// what the session registry refuses is replayed on the whole server, in cli.
func TestUnusableRequestsCorpus(t *testing.T) {
	var rows []struct {
		Name, Method, Path, Body string
		Status                   int
		Detail                   *string
		Sessions                 []string
	}
	decodeCorpus(t, "security_requests", "unusable", &rows)
	for _, row := range rows {
		if row.Method+row.Path == "POST/api/sessions" || row.Method == "PATCH" {
			continue
		}
		ts := profileServer(t)
		ts.reg.add("s1", "alice", "public")
		if group := "{group}"; strings.Contains(row.Path, group) {
			created := ts.do("POST", "/api/fanout/groups", `{"worker_ids": ["s1"]}`, adminHeaders())
			id, _ := decode(t, created.Body.Bytes())["group_id"].(string)
			row.Path = strings.Replace(row.Path, group, id, 1)
		}
		stopped := 1.0
		ts.reg.statuses["s1"].StoppedAt = &stopped
		who := adminHeaders()
		if row.Path == "/api/keys" { // a key belongs to its maker's tenant
			who["X-Tenant"] = "acme"
		}
		rec := ts.do(row.Method, row.Path, row.Body, who)
		if rec.Code != row.Status || row.Detail != nil && decode(t, rec.Body.Bytes())["detail"] != *row.Detail {
			t.Errorf("%s: %d %s", row.Name, rec.Code, rec.Body.String())
		}
		if (len(ts.reg.deleted) == 0) != slices.Contains(row.Sessions, "s1") {
			t.Errorf("%s: deleted %v", row.Name, ts.reg.deleted)
		}
		if row.Path == "/api/profiles" {
			var stored []any
			_ = json.Unmarshal(ts.do("GET", "/api/profiles", "", adminHeaders()).Body.Bytes(), &stored)
			if (len(stored) == 1) != (row.Status == http.StatusOK) {
				t.Errorf("%s: stored %v", row.Name, stored)
			}
		}
	}
}

// A port that is blank, zero or false was not given; one an update cannot read
// is refused rather than taken for a cleared port.
func TestProfilePort(t *testing.T) {
	ts := profileServer(t)
	for _, port := range []string{`""`, `0`, `"0"`, `false`, `null`} {
		rec := ts.do("POST", "/api/profiles", `{"port": `+port+`}`, adminHeaders())
		if rec.Code != http.StatusOK || decode(t, rec.Body.Bytes())["port"] != nil {
			t.Errorf("%s: %d %s", port, rec.Code, rec.Body.String())
		}
	}
	id, _ := decode(t, ts.do("POST", "/api/profiles", `{"port": 22}`, adminHeaders()).Body.Bytes())["profile_id"].(string)
	for _, step := range []struct {
		port   string
		status int
		want   any
	}{
		{`"soon"`, http.StatusUnprocessableEntity, 22.0},
		{`"2222"`, http.StatusOK, 2222.0},
		{`null`, http.StatusOK, nil},
	} {
		rec := ts.do("PUT", "/api/profiles/"+id, `{"port": `+step.port+`}`, adminHeaders())
		stored := decode(t, ts.do("GET", "/api/profiles/"+id, "", adminHeaders()).Body.Bytes())
		if rec.Code != step.status || stored["port"] != step.want {
			t.Errorf("port %s: %d, stored %v", step.port, rec.Code, stored["port"])
		}
	}
}

// TestFanoutMalformedBodyCorpus: a body that is no object is refused by each
// route that reads one, the empty body included.
func TestFanoutMalformedBodyCorpus(t *testing.T) {
	var answers map[string]struct {
		Body   map[string]any
		Status int
	}
	decodeCorpus(t, "fanout_routes", "malformed_body", &answers)
	ts := newTestServer(t, nil)
	created := decode(t, ts.do("POST", "/api/fanout/groups", `{"name": "g"}`, adminHeaders()).Body.Bytes())
	group := "/api/fanout/groups/" + created["group_id"].(string)
	paths := map[string]string{"create": "/api/fanout/groups", "send": group + "/send", "grant": group + "/grants"}
	if len(answers) != len(paths) {
		t.Fatalf("corpus covers %v", answers)
	}
	for route, want := range answers {
		for _, body := range []string{"[]", "null", `"x"`, "{", ""} {
			rec := ts.do("POST", paths[route], body, adminHeaders())
			if rec.Code != want.Status || !reflect.DeepEqual(decode(t, rec.Body.Bytes()), want.Body) {
				t.Errorf("%s of %q: %d %s", route, body, rec.Code, rec.Body.String())
			}
		}
	}
}

// What a fan-out group is given is what it holds; null, and nothing, is the default.
func TestFanoutGroupKeepsItsFields(t *testing.T) {
	for body, want := range map[string]fanout.Group{
		`{"worker_ids": ["s1"], "name": "x", "mode": "sequential", "stop_on_first_error": true, "error_pattern": "E",
			"quiesce_ms": "1", "max_response_ms": 2.9, "divergence_threshold": " 0.5 "}`: {
			Name: "x", WorkerIDs: []string{"s1"}, Mode: "sequential", StopOnFirstError: true, ErrorPattern: "E",
			QuiesceMS: 1, MaxResponseMS: 2, DivergenceThreshold: 0.5,
		},
		`{"error_pattern": null, "quiesce_ms": null, "max_response_ms": null, "divergence_threshold": null}`: {
			WorkerIDs: []string{}, Mode: "parallel", QuiesceMS: 500, MaxResponseMS: 10_000, DivergenceThreshold: 0.8,
		},
		`{"quiesce_ms": 0, "max_response_ms": 0, "divergence_threshold": 0}`: {
			WorkerIDs: []string{}, Mode: "parallel",
		},
	} {
		fields, ok := decodeJSONText(body)
		if got, err := groupFromBody(fields); !ok || err != nil || !reflect.DeepEqual(*got, want) {
			t.Errorf("%s: %+v, %v", body, got, err)
		}
	}
}

// A body that cannot be read is not a request for the defaults.
func TestUnreadableBodyCreatesNothing(t *testing.T) {
	ts := profileServer(t)
	id, _ := decode(t, ts.do("POST", "/api/profiles", `{"name": "p"}`, adminHeaders()).Body.Bytes())["profile_id"].(string)
	for _, route := range []string{
		"POST /api/tunnels", "POST /api/connect", "POST /api/profiles",
		"PUT /api/profiles/" + id, "POST /api/profiles/" + id + "/connect",
	} {
		method, path, _ := strings.Cut(route, " ")
		rec := ts.do(method, path, `[1]`, adminHeaders())
		if rec.Code != http.StatusUnprocessableEntity || len(ts.reg.created) != 0 {
			t.Errorf("%s: %d %s", route, rec.Code, rec.Body.String())
		}
	}
}

// A bulk delete never reaches further than its filter says, and only a filter that is
// there and empty means every session.
func TestBulkDeleteFilterIsNotWidened(t *testing.T) {
	refused := http.StatusUnprocessableEntity
	for _, tc := range []struct {
		body    string
		status  int
		deleted []string
	}{
		{`{"filter": {}}`, http.StatusOK, []string{"s1", "s2"}},
		{`{"filter": {"state": "stopped"}}`, http.StatusOK, []string{"s1"}},
		{`{"filter": {"state": " stopped "}}`, refused, nil},
		{`{"filter": {"state": "error"}}`, http.StatusOK, nil},
		{`{"filter": {"older_than_s": "60"}}`, http.StatusOK, []string{"s1"}},
		{`{"filter": {"older_than_s": " 1e12 "}}`, http.StatusOK, nil},
		{`{"filter": {"state": "running", "older_than_s": 60}}`, http.StatusOK, nil},
		{``, refused, nil},
		{`{}`, refused, nil},
		{`{"filter": null}`, refused, nil},
		{`{"filter": []}`, refused, nil},
		{`{"filter": "stopped"}`, refused, nil},
		{`{"state": "stopped"}`, refused, nil},
		{`{"Filter": {"state": "stopped"}}`, refused, nil},
		{`{"filter": {}, "state": "stopped"}`, refused, nil},
		{`{"filter": {"status": "stopped"}}`, refused, nil},
		{`{"filter": {"State": "stopped"}}`, refused, nil},
		{`{"filter": {"state": "stopped", "older_than": 60}}`, refused, nil},
		{`{"filter": {"state": "stopping"}}`, refused, nil},
		{`{"filter": {"state": ""}}`, refused, nil},
		{`{"filter": {"state": null}}`, refused, nil},
		{`{"filter": {"state": ["stopped"]}}`, refused, nil},
		{`{"filter": {"older_than_s": null}}`, refused, nil},
		{`{"filter": {"older_than_s": "soon"}}`, refused, nil},
		{`{"filter": {"older_than_s": "nan"}}`, refused, nil},
		{`{"filter": {"older_than_s": [1]}}`, refused, nil},
	} {
		ts := newTestServer(t, nil)
		ts.reg.add("s1", "admin1", "public")
		ts.reg.add("s2", "admin1", "public")
		stoppedAt := ts.srv.clock.Wall() - 3600
		ts.reg.statuses["s1"].LifecycleState, ts.reg.statuses["s1"].StoppedAt = LifecycleStopped, &stoppedAt
		ts.reg.statuses["s2"].LifecycleState = LifecycleRunning
		rec := ts.do("DELETE", "/api/sessions", tc.body, adminHeaders())
		slices.Sort(ts.reg.deleted)
		if rec.Code != tc.status || !slices.Equal(ts.reg.deleted, tc.deleted) {
			t.Errorf("%s: %d %s, deleted %v", tc.body, rec.Code, rec.Body.String(), ts.reg.deleted)
		}
	}
}
