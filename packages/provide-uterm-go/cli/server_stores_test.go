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
)

// Connection profiles are kept in the directory that the configuration names.
func TestTheServerKeepsProfilesWhereItIsTold(t *testing.T) {
	cfg, _ := auditedConfig(t)
	cfg.Profiles.Directory = filepath.Join(t.TempDir(), "profiles")
	bundle, err := buildServerFromConfig(context.Background(), cfg, "")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = bundle.shutdown() }()
	request := httptest.NewRequest(http.MethodPost, "/api/profiles",
		strings.NewReader(`{"name":"box","connector_type":"ssh","host":"box.example"}`))
	request.Header.Set("Authorization", "Bearer "+bundle.devToken)
	request.Header.Set("Content-Type", "application/json")
	answer := httptest.NewRecorder()
	bundle.srv.Handler().ServeHTTP(answer, request)
	kept, err := os.ReadFile(filepath.Join(cfg.Profiles.Directory, "profiles.json"))
	if err != nil || !strings.Contains(string(kept), "box.example") {
		t.Errorf("%d %s; kept %s, %v", answer.Code, answer.Body, kept, err)
	}
}

// A server that is down listens to no logins: the next one has the socket, and
// what it is told of is not told to the one before.
func TestAServerThatIsDownHasLeftTheLoginSocket(t *testing.T) {
	cfg, _ := auditedConfig(t)
	socket := filepath.Join(shortCaptureDir(t), "n.sock")
	cfg.Pam.NotifySocket = &socket
	for range 20 {
		bundle, err := buildServerFromConfig(context.Background(), cfg, "")
		if err != nil {
			t.Fatal(err)
		}
		waitFor(t, "the login socket", func() bool { return pathExists(socket) })
		if err := bundle.shutdown(); err != nil {
			t.Fatal(err)
		}
		if pathExists(socket) {
			t.Fatal("the socket is still there")
		}
	}
}

func pathExists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}
