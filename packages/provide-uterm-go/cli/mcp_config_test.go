//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
)

func TestMCPConfigDefaults(t *testing.T) {
	var out, errw bytes.Buffer
	code := Execute([]string{"mcp-config"}, &out, &errw)
	if code != 0 {
		t.Fatalf("mcp-config exit = %d, stderr=%q", code, errw.String())
	}
	var parsed struct {
		MCPServers struct {
			Uterm struct {
				Command string   `json:"command"`
				Args    []string `json:"args"`
			} `json:"uterm"`
		} `json:"mcpServers"`
	}
	if err := json.Unmarshal(out.Bytes(), &parsed); err != nil {
		t.Fatalf("unmarshal mcp-config output: %v\n%s", err, out.String())
	}
	if parsed.MCPServers.Uterm.Command != "uterm-mcp" {
		t.Fatalf("command = %q, want uterm-mcp", parsed.MCPServers.Uterm.Command)
	}
	wantArgs := []string{"--url", "http://127.0.0.1:8780", "--role", "viewer"}
	if strings.Join(parsed.MCPServers.Uterm.Args, "|") != strings.Join(wantArgs, "|") {
		t.Fatalf("args = %v, want %v", parsed.MCPServers.Uterm.Args, wantArgs)
	}
}

func TestMCPConfigCustomFlags(t *testing.T) {
	var out, errw bytes.Buffer
	code := Execute([]string{"mcp-config", "--url", "http://127.0.0.1:9999/", "--role", "operator"}, &out, &errw)
	if code != 0 {
		t.Fatalf("mcp-config exit = %d, stderr=%q", code, errw.String())
	}
	var parsed struct {
		MCPServers map[string]struct {
			Command string   `json:"command"`
			Args    []string `json:"args"`
		} `json:"mcpServers"`
	}
	if err := json.Unmarshal(out.Bytes(), &parsed); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	wantArgs := []string{"--url", "http://127.0.0.1:9999", "--role", "operator"}
	if strings.Join(parsed.MCPServers["uterm"].Args, "|") != strings.Join(wantArgs, "|") {
		t.Fatalf("args = %v, want %v", parsed.MCPServers["uterm"].Args, wantArgs)
	}
}

func TestMCPConfigInvalidRole(t *testing.T) {
	var out, errw bytes.Buffer
	code := Execute([]string{"mcp-config", "--role", "superuser"}, &out, &errw)
	if code == 0 {
		t.Fatal("expected non-zero exit for invalid role")
	}
	if !strings.Contains(errw.String(), "invalid --role") {
		t.Fatalf("unexpected stderr: %q", errw.String())
	}
}
