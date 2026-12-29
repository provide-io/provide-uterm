//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package main

import (
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/manager"
)

// The address of the command line is the one that is judged, and the one that is
// listened on: without a token, none that others can reach.
func TestAnAddressForOthersNeedsAToken(t *testing.T) {
	t.Setenv("UTERM_MANAGER_API_TOKEN", "")
	t.Setenv("UTERM_MANAGER_ALLOW_UNAUTHENTICATED", "")
	for _, host := range []string{"0.0.0.0", "::", "", "192.0.2.1"} {
		cfg := manager.DefaultManagerConfig()
		if _, err := parseArgs(&cfg, []string{"--host", host, "--port", "0"}); err != nil {
			t.Fatal(err)
		}
		if err := run(cfg); err == nil || !strings.Contains(err.Error(), "token is required") {
			t.Errorf("%q: %v", host, err)
		}
	}
}

// A manager that is told to end ends its workers and writes the fleet down. Another that
// finds its address taken leaves what is written alone.
func TestAManagerThatEndsWritesTheFleetDown(t *testing.T) {
	t.Setenv("UTERM_MANAGER_API_TOKEN", "")
	directory := t.TempDir()
	cfg := manager.DefaultManagerConfig()
	taken, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	cfg.Port = taken.Addr().(*net.TCPAddr).Port
	cfg.StateFile = filepath.Join(directory, "state.json")
	cfg.LogDir, cfg.TimeseriesDir = directory, directory
	if err := run(cfg); err == nil {
		t.Fatal("it runs at an address that is taken")
	}
	if _, err := os.Stat(cfg.StateFile); err == nil {
		t.Error("it wrote a state although it never served")
	}
	_ = taken.Close()

	done := make(chan error, 1)
	go func() { done <- run(cfg) }()
	address := "http://" + taken.Addr().String()
	deadline := time.Now().Add(10 * time.Second)
	for {
		resp, err := http.Post(address+"/swarm/desired", "application/json", strings.NewReader(`{"count":3}`))
		if err == nil {
			_ = resp.Body.Close()
			break
		}
		if time.Now().After(deadline) {
			t.Fatal(err)
		}
		time.Sleep(10 * time.Millisecond)
	}
	if self, err := os.FindProcess(os.Getpid()); err != nil || self.Signal(syscall.SIGTERM) != nil {
		t.Fatal("no signal can be sent")
	}
	if err := <-done; err != nil {
		t.Errorf("it ends with %v", err)
	}
	state, err := os.ReadFile(cfg.StateFile)
	if err != nil || !strings.Contains(string(state), `"desired_agents": 3`) {
		t.Errorf("written down: %s (%v)", state, err)
	}
}
