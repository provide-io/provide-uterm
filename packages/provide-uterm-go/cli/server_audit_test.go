//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/bootstrap"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

func auditedConfig(t *testing.T) (*serverconfig.UtermServerConfig, string) {
	t.Helper()
	dir := t.TempDir()
	t.Setenv("UTERM_DEV_TOKEN_PATH", filepath.Join(dir, "token"))
	cfg := buildFailureConfig()
	log, database := filepath.Join(dir, "audit.log"), filepath.Join(dir, "control.db")
	cfg.Auth.Mode = "dev_token"
	cfg.Audit.ChainEnabled, cfg.Audit.ChainFile = true, &log
	cfg.ControlPlane.Backend, cfg.ControlPlane.DatabaseURL = "sqlite", &database
	return cfg, log
}

// What is done to a server is in its audit log, one run after the other, and
// the control plane knows where the log has to end.
func TestTheServerKeepsAnAuditLog(t *testing.T) {
	cfg, log := auditedConfig(t)
	for range 2 {
		run := *cfg
		bundle, err := buildServerFromConfig(context.Background(), &run, "")
		if err != nil {
			t.Fatal(err)
		}
		request := httptest.NewRequest(http.MethodPost, "/api/keys", strings.NewReader(`{"name":"ci","scopes":["viewer"]}`))
		request.Header.Set("Authorization", "Bearer "+bundle.devToken)
		answer := httptest.NewRecorder()
		bundle.srv.Handler().ServeHTTP(answer, request)
		if err := bundle.shutdown(); err != nil {
			t.Fatal(err)
		}
	}
	text, err := os.ReadFile(log)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Count(string(text), `"action":"auth.success"`) != 2 {
		t.Errorf("the log is\n%s", text)
	}

	engine, err := bootstrap.New(controlPlaneConfig(cfg))
	if err != nil {
		t.Fatal(err)
	}
	if err := engine.Open(context.Background()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = engine.Close(context.Background()) }()
	head, err := engine.GetAuditHead(context.Background())
	if err != nil || head == nil {
		t.Fatalf("%v, %v", head, err)
	}
	if result := audit.Verify(log, &audit.Head{Seq: head.Seq, Hash: head.RecordHash}); !result.OK || result.Count != int(head.Seq) {
		t.Errorf("%+v, kept %+v", result, head)
	}
}

// A log that cannot be read is not continued as if it were new.
func TestAnAuditLogThatCannotBeRead(t *testing.T) {
	cfg, log := auditedConfig(t)
	below := filepath.Join(log, "below")
	if err := os.WriteFile(log, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	cfg.Audit.ChainFile = &below
	if bundle, err := buildServerFromConfig(context.Background(), cfg, ""); err == nil || bundle != nil {
		t.Errorf("%v, %v", bundle, err)
	}
}

// An identity webhook that fails is audited too.
func TestAFailedIdentityWebhookIsAudited(t *testing.T) {
	cfg, log := auditedConfig(t)
	idp := httptest.NewServer(http.NotFoundHandler())
	defer idp.Close()
	secret := strings.Repeat("s3cret", 6)
	cfg.Auth.IdentityProvider, cfg.Auth.WebhookIDPURL, cfg.Auth.WebhookIDPSecret = "webhook", &idp.URL, &secret // pragma: allowlist secret
	bundle, err := buildServerFromConfig(context.Background(), cfg, "")
	if err != nil {
		t.Fatal(err)
	}
	request := httptest.NewRequest(http.MethodGet, "/api/sessions", nil)
	bundle.srv.Handler().ServeHTTP(httptest.NewRecorder(), request)
	if err := bundle.shutdown(); err != nil {
		t.Fatal(err)
	}
	if text, _ := os.ReadFile(log); !strings.Contains(string(text), `"action":"auth.webhook_idp_failure"`) {
		t.Errorf("the log is\n%s", text)
	}
}
