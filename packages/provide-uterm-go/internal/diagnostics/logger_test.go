// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

package diagnostics

import (
	"bytes"
	"encoding/json"
	"errors"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

type secretValuer struct{ called *bool }

func (v secretValuer) LogValue() slog.Value { *v.called = true; return slog.StringValue("privateLazy") }

func TestHostedDiagnostics(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "hosted_diagnostics.json"))
	if err != nil {
		t.Fatal(err)
	}
	var fixture struct {
		Marker string
		Proxy  string
		Detail string `json:"error_detail"`
	}
	if err := json.Unmarshal(raw, &fixture); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	logger := Protect(slog.New(slog.NewJSONHandler(&out, nil)))
	logger.Info("http_request", "request_id", fixture.Marker, "trusted", []string{fixture.Proxy}, "status", 200)
	logger.Warn("audit_chain_append_failed", "action", fixture.Marker, "error", errors.New(fixture.Detail))
	for _, value := range []string{fixture.Marker, fixture.Proxy, fixture.Detail} {
		if strings.Contains(out.String(), value) {
			t.Fatal("diagnostic included a private field")
		}
	}
	records := json.NewDecoder(&out)
	var request, failure map[string]any
	if records.Decode(&request) != nil || request["msg"] != "http_request" || request["status"] != float64(200) {
		t.Fatal("missing request outcome")
	}
	if records.Decode(&failure) != nil || failure["msg"] != "audit_chain_append_failed" || failure["failed"] != true {
		t.Fatal("missing audit failure")
	}
}

func TestProtect(t *testing.T) {
	if Protect(nil) == nil {
		t.Fatal("missing default logger")
	}
	var out bytes.Buffer
	raw := slog.New(slog.NewTextHandler(&out, nil))
	log := Protect(raw)
	if Protect(log) != log {
		t.Fatal("nested policy")
	}
	called := false
	child := log.With("path", "privatePath", "attempt", 3, "status", "privateValue", "error", errors.New("privateError")).
		WithGroup("privateGroup").With("url", "privateURL", "duration_ms", 7)
	child.Warn("privateMessage", []any{"body", "privateBody", slog.Group("privateKeys", "status", 200), "count", secretValuer{&called}, "privateUnkeyed"}...)
	child.Debug("privateDebug")
	log.Info("gateway_logged_in", "status", 200)
	got := out.String()
	if called || strings.Contains(got, "private") || strings.Count(got, "\n") != 2 {
		t.Fatalf("privacy or admission failure %q", got)
	}
	for _, want := range []string{"msg=diagnostic", "msg=gateway_logged_in", "attempt=3", "status=200", "duration_ms=7"} {
		if !strings.Contains(got, want) {
			t.Errorf("missing %q in %q", want, got)
		}
	}
}

func TestEventFields(t *testing.T) {
	raw := slog.Default()
	if GetLogger(t.Context(), "provide.uterm.test") == nil || slog.Default() != raw {
		t.Fatal("unexpected SDK setup")
	}
	var out bytes.Buffer
	log := Protect(slog.New(slog.NewTextHandler(&out, nil)))
	log.Info("http_request", "trace_flags", "01", "route", RegisteredRoute("GET /healthz"))
	log.Info("http_request", "trace_flags", "FF", "route", "privateQuery", "trace_flags", "012")
	log.Info("dev_idp_token_issued", "location", "UTERM_DEV_TOKEN_PATH", "location", "privatePath", "subject", "privateUser")
	log.Info("setting_without_effect", "name", Setting("auth.mode"), "reason", Setting("unsupported"), "entry", "privateName")
	log.Info("security_posture", "secure", true, "enabled", "privateEnabled")
	log.Info("audit_chain_integrity_alarm", "reason", "unparseable line 3")
	log.Warn("capture_state_file_ignored", "reason", "not an object")
	log.Warn("webhook_delivery_blocked", "reason", "unsafe_destination", "reason", "privateReason")
	log.With("route", RegisteredRoute("privateWith")).Info("http_request", "name", Setting("privateSetting"))
	got := out.String()
	if strings.Contains(got, "private") || strings.Count(got, "trace_flags=") != 1 {
		t.Fatalf("private or invalid fields: %s", got)
	}
	for _, want := range []string{`route="GET /healthz"`, "trace_flags=01", "location=UTERM_DEV_TOKEN_PATH", "name=auth.mode", "reason=unsupported", "secure=true", "unparseable line 3", "not an object", "unsafe_destination"} {
		if !strings.Contains(got, want) {
			t.Errorf("missing %q in %s", want, got)
		}
	}
}
