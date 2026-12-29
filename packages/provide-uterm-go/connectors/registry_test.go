//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"crypto/ed25519"
	"crypto/rand"
	"encoding/pem"
	"errors"
	"reflect"
	"testing"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

func TestRegisteredTypes(t *testing.T) {
	got := RegisteredTypes()
	want := []string{"pty_capture", "shell", "ssh", "telnet", "websocket"}
	// want ⊆ got (custom registrations may add more).
	set := map[string]bool{}
	for _, g := range got {
		set[g] = true
	}
	for _, w := range want {
		if !set[w] {
			t.Fatalf("RegisteredTypes missing %q: %v", w, got)
		}
	}
	// Sorted.
	sorted := append([]string(nil), got...)
	if !reflect.DeepEqual(got, sortedCopy(sorted)) {
		t.Fatalf("RegisteredTypes not sorted: %v", got)
	}
}

func sortedCopy(s []string) []string {
	out := append([]string(nil), s...)
	for i := 1; i < len(out); i++ {
		for j := i; j > 0 && out[j-1] > out[j]; j-- {
			out[j-1], out[j] = out[j], out[j-1]
		}
	}
	return out
}

func TestBuildUnknownType(t *testing.T) {
	if _, err := Build("s", "n", "nonexistent", nil); err == nil {
		t.Fatal("expected unsupported connector_type error")
	}
	// Whatever is refused here is refused for good.
	for kind, config := range map[string]map[string]any{"nope": nil, "websocket": {}} {
		var settings *transports.SettingsError
		if _, err := Build("s", "S", kind, config); !errors.As(err, &settings) {
			t.Errorf("%s: %v", kind, err)
		}
	}
}

func TestBuildEachBuiltin(t *testing.T) {
	cases := []struct {
		typ    string
		config map[string]any
	}{
		{"shell", nil},
		{"telnet", map[string]any{"host": "h", "port": 23}},
		{"ssh", map[string]any{"host": "h", "insecure_no_host_check": true}},
		{"websocket", map[string]any{"url": "ws://127.0.0.1:8/x"}},
	}
	for _, tc := range cases {
		c, err := Build("s", "n", tc.typ, tc.config)
		if err != nil || c == nil {
			t.Fatalf("Build(%s): %v %v", tc.typ, c, err)
		}
	}
}

func TestBuildRejectsUnknownConfigKeys(t *testing.T) {
	cases := []struct {
		typ    string
		config map[string]any
	}{
		{"shell", map[string]any{"bogus": 1}},
		{"telnet", map[string]any{"bogus": 1}},
		{"ssh", map[string]any{"insecure_no_host_check": true, "bogus": 1}},
		{"websocket", map[string]any{"url": "ws://h/x", "bogus": 1}},
	}
	for _, tc := range cases {
		if _, err := Build("s", "n", tc.typ, tc.config); err == nil {
			t.Fatalf("Build(%s) should reject unknown config key", tc.typ)
		}
	}
}

func TestRegisterCustomFactory(t *testing.T) {
	called := false
	Register("custom-fake", func(sessionID, displayName string, _ map[string]any) (Connector, error) {
		called = true
		return newShell(sessionID, displayName, nil)
	})
	c, err := Build("s", "n", "custom-fake", nil)
	if err != nil || c == nil || !called {
		t.Fatalf("custom factory: %v %v called=%v", c, err, called)
	}
	// Custom type appears in RegisteredTypes.
	found := false
	for _, ty := range RegisteredTypes() {
		if ty == "custom-fake" {
			found = true
		}
	}
	if !found {
		t.Fatal("custom-fake missing from RegisteredTypes")
	}
}

func TestWebSocketConstructionErrors(t *testing.T) {
	cases := map[string]map[string]any{
		"missing url":  {},
		"bad scheme":   {"url": "http://example.com"},
		"missing host": {"url": "ws:///path"},
		"unparseable":  {"url": "ws://%zz"},
	}
	for name, cfg := range cases {
		if _, err := newWebSocket("s", "n", cfg); err == nil {
			t.Fatalf("%s: expected error", name)
		}
	}
}

func TestSSHConstructionPolicy(t *testing.T) {
	// known_hosts absent and not insecure → refuse.
	if _, err := newSSH("s", "n", map[string]any{"host": "h"}); err == nil {
		t.Fatal("ssh without known_hosts/insecure should be refused")
	}
	// known_hosts path accepted.
	if _, err := newSSH("s", "n", map[string]any{"host": "h", "known_hosts": "/etc/ssh/known_hosts"}); err != nil {
		t.Fatalf("ssh with known_hosts: %v", err)
	}
	// client_key_path rejected.
	if _, err := newSSH("s", "n", map[string]any{
		"host": "h", "insecure_no_host_check": true, "client_key_path": "/id",
	}); err == nil {
		t.Fatal("client_key_path should be rejected")
	}
	// A key arrives as bytes from an embedder.
	_, private, _ := ed25519.GenerateKey(rand.Reader)
	block, err := ssh.MarshalPrivateKey(private, "")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := newSSH("s", "n", map[string]any{
		"host": "h", "insecure_no_host_check": true, "client_key_data": pem.EncodeToMemory(block),
	}); err != nil {
		t.Fatalf("ssh with client_key_data bytes: %v", err)
	}
}

func TestConfigHelpers(t *testing.T) {
	cc := map[string]any{
		"s": "v", "empty": "", "i": 3, "i64": int64(4), "f": float64(5),
		"b": true,
	}
	if configStr(nil, "s", "fb") != "fb" || configStr(cc, "s", "fb") != "v" || configStr(cc, "empty", "fb") != "fb" {
		t.Fatal("configStr")
	}
	if configInt(nil, "i", 9) != 9 || configInt(cc, "i", 0) != 3 || configInt(cc, "i64", 0) != 4 ||
		configInt(cc, "f", 0) != 5 || configInt(cc, "s", 7) != 7 {
		t.Fatal("configInt")
	}
	if configBool(nil, "b", true) != true || configBool(cc, "b", false) != true || configBool(cc, "missing", true) != true {
		t.Fatal("configBool")
	}
}
