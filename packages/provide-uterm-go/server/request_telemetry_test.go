//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	ptel "github.com/provide-io/provide-telemetry/go"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestRequestTraceCorpus(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "telemetry_trace.json"))
	if err != nil {
		t.Fatal(err)
	}
	var rows []struct {
		Headers  []string
		Accepted bool
	}
	if err := json.Unmarshal(raw, &rows); err != nil || len(rows) == 0 {
		t.Fatalf("trace fixtures: %v", err)
	}
	ts := newTestServer(t, nil)
	for i, row := range rows {
		req := httptest.NewRequest(http.MethodGet, "/healthz", nil)
		for _, v := range row.Headers {
			req.Header.Add("Traceparent", v)
		}
		req.Header.Set("Baggage", "example=private")
		req.Header.Set("Tracestate", "service=private")
		var want ptel.PropagationContext
		if row.Accepted {
			fields := strings.Split(row.Headers[0], "-")
			want = ptel.PropagationContext{Traceparent: row.Headers[0], TraceID: fields[1], SpanID: fields[2]}
		}
		ts.srv.requestLogging(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
			if got := ptel.GetPropagationContext(r.Context()); got != want || len(ptel.GetBoundFields(r.Context())) != 0 {
				t.Errorf("row %d: unexpected trace or baggage", i)
			}
		})).ServeHTTP(httptest.NewRecorder(), req)
		if ptel.GetPropagationContext(req.Context()) != (ptel.PropagationContext{}) {
			t.Errorf("row %d leaked request context", i)
		}
	}
}

// Each child starts with a fresh SDK, as an application embedding the server
// would. Never reconfigure a process-wide provider shared by other tests.
func TestRequestTelemetryAdmission(t *testing.T) {
	const probe = "UTERM_TEST_TELEMETRY_PROBE"
	traceID, spanID := strings.Repeat("ab", 16), strings.Repeat("cd", 8)
	if os.Getenv(probe) == "1" {
		before := slog.Default()
		ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) { deps.Logger = nil })
		ts.do("GET", "/api/sessions/privateSession/snapshot?key=privateQuery", "", map[string]string{
			"Traceparent": "00-" + traceID + "-" + spanID + "-03",
			"Tracestate":  "org=privateState", "Baggage": "account=privateBag",
			"X-Request-ID": "privateRequest", "Authorization": "Bearer privateAuth",
		})
		ts.do("GET", "/privateUnknown", "", nil)
		if ptel.GetRuntimeStatus().SetupDone || before != slog.Default() {
			t.Fatal("embedded server changed process telemetry")
		}
		return
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		consent, rate string
		want          int
	}{
		{"full", "1", 2}, {"none", "1", 0}, {"full", "0", 0},
	} {
		t.Run(tc.consent+tc.rate, func(t *testing.T) {
			cmd := exec.CommandContext(t.Context(), binary, "-test.run=^TestRequestTelemetryAdmission$")
			cmd.Env = []string{probe + "=1", "PROVIDE_LOG_LEVEL=DEBUG", "PROVIDE_LOG_FORMAT=json",
				"PROVIDE_CONSENT_LEVEL=" + tc.consent, "PROVIDE_SAMPLING_LOGS_RATE=" + tc.rate}
			var logs, stdout bytes.Buffer
			cmd.Stdout, cmd.Stderr = &stdout, &logs
			if err := cmd.Run(); err != nil {
				t.Fatalf("probe: %v", err)
			}
			// The test harness itself prints PASS and, with -cover,
			// a coverage summary. Neither comes from the server.
			tail, pass := strings.CutPrefix(stdout.String(), "PASS\n")
			if !pass || tail != "" && (testing.CoverMode() == "" || !strings.HasPrefix(tail, "coverage: ") || strings.Count(tail, "\n") != 1) {
				t.Fatal("non-test data reached protocol stdout")
			}
			// Startup emits the setting name block_private_connector_targets.
			// Check the actual request values, including on non-access records.
			for _, label := range []string{"session", "query", "state", "bag", "request", "auth", "unknown"} {
				if strings.Contains(strings.ToLower(logs.String()), "private"+label) {
					t.Errorf("request data reached stderr: %s", label)
				}
			}
			var records []map[string]any
			for _, line := range strings.Split(logs.String(), "\n") {
				if !strings.Contains(line, "http_request") {
					continue
				}
				var record map[string]any
				if err := json.Unmarshal([]byte(line), &record); err != nil {
					t.Fatal(err)
				}
				records = append(records, record)
			}
			if len(records) != tc.want {
				t.Fatalf("got %d access records, want %d", len(records), tc.want)
			}
			if tc.want == 0 {
				return
			}
			if r := records[0]; r["trace.id"] != traceID || r["span.id"] != spanID || r["trace_flags"] != "03" ||
				r["route"] != "GET /api/sessions/{session_id}/snapshot" {
				t.Error("request record lacks SDK trace or route")
			}
			if r := records[1]; r["trace.id"] != nil || r["span.id"] != nil || r["trace_flags"] != nil || r["route"] != "unmatched" {
				t.Error("unmatched request leaked another request's trace or route")
			}
		})
	}
}
