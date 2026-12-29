// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//go:build unix

package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	ptel "github.com/provide-io/provide-telemetry/go"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/manager"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestManagerCLI(t *testing.T) {
	if os.Getenv("UTERM_TEST_MANAGER_CHILD") != "1" {
		return
	}
	os.Args = append([]string{"uterm-manager"}, os.Args[3:]...)
	main()
}

func launchManager(t *testing.T, level string, valid bool, args ...string) string {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	dir := t.TempDir()
	flags := []string{"-test.run=^TestManagerCLI$", "--", "--host", "127.0.0.1", "--port", "0"}
	cmd := exec.CommandContext(ctx, os.Args[0], append(flags, args...)...)
	cmd.Dir = dir
	cmd.Env = []string{"HOME=" + dir, "UTERM_TEST_MANAGER_CHILD=1", "XDG_CONFIG_HOME=" + dir, "XDG_CACHE_HOME=" + dir, "UTERM_DEV_TOKEN_PATH=" + filepath.Join(dir, "token"), "PROVIDE_LOG_LEVEL=" + level}
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err = cmd.Start(); err != nil {
		t.Fatal(err)
	}
	scanner := bufio.NewScanner(stdout)
	var logs strings.Builder
	port := 0
	for scanner.Scan() {
		line := scanner.Text()
		logs.WriteString(line + "\n")
		if raw, ok := strings.CutPrefix(line, "uterm-manager port "); ok {
			port, _ = strconv.Atoi(raw)
			if err := cmd.Process.Signal(os.Interrupt); err != nil {
				t.Error(err)
			}
		}
	}
	err = cmd.Wait()
	if ctx.Err() != nil || scanner.Err() != nil || valid != (err == nil) || valid != (port > 0 && port <= 65535) {
		t.Fatalf("manager %q, port %d, result %v, stderr %s", args, port, err, stderr.String())
	}
	if !valid && !strings.Contains(stderr.String(), "--log-level") {
		t.Error("missing log-level diagnostic")
	}
	return logs.String() + stderr.String()
}

func TestStandaloneLevels(t *testing.T) {
	var fixture struct {
		Levels  []struct{ Value, Level string } `json:"log_levels"`
		Invalid []*string                       `json:"invalid_log_levels"`
	}
	data, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "manager_log_levels.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(data, &fixture); err != nil {
		t.Fatal(err)
	}
	for _, row := range fixture.Levels {
		show := row.Level == "TRACE" || row.Level == "DEBUG" || row.Level == "INFO"
		level := "INFO"
		if show {
			level = "ERROR"
		}
		logs := launchManager(t, level, true, "--log-level", row.Value)
		if strings.Contains(logs, "swarm_manager_starting") != show {
			t.Errorf("wrong startup visibility for %q", row.Value)
		}
	}
	for _, value := range fixture.Invalid {
		args := []string{"--log-level"}
		if value != nil {
			args = append(args, *value)
		}
		launchManager(t, "INFO", false, args...)
	}
	for _, level := range []string{"INFO", "ERROR"} {
		if strings.Contains(launchManager(t, level, true), "swarm_manager_starting") != (level == "INFO") {
			t.Errorf("ignored SDK level %q", level)
		}
	}
}

func TestEmbeddedManagerKeepsHostLogging(t *testing.T) {
	t.Chdir(t.TempDir())
	var logs bytes.Buffer
	settings := ptel.DefaultTelemetryConfig()
	settings.Logging.Level = "WARN"
	if _, err := ptel.SetupTelemetry(ptel.WithConfig(settings), ptel.WithLogOutput(&logs)); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = ptel.ShutdownTelemetry(t.Context()) }()
	cfg := manager.DefaultManagerConfig()
	cfg.LogLevel = "critical"
	app, handler, err := manager.CreateManagerApp(cfg, manager.AppOptions{})
	if err != nil {
		t.Fatal(err)
	}
	defer app.M.Close(false)
	req := httptest.NewRequest("GET", "/unknown", nil)
	req.Header.Set("Origin", "null")
	handler.ServeHTTP(httptest.NewRecorder(), req)
	if !strings.Contains(logs.String(), "foreign_page_refused") {
		t.Error("missing warning in host sink")
	}
}
