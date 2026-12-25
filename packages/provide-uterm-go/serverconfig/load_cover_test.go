//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"os"
	"path/filepath"
	"testing"
)

func TestPyTypeNameDefault(t *testing.T) {
	// A type not enumerated in the switch hits the fmt.Sprintf("%T") default.
	if got := pyTypeName([]byte("x")); got != "[]uint8" {
		t.Fatalf("pyTypeName default = %q", got)
	}
}

func TestApplyGraphicalTargetsWithConfigTable(t *testing.T) {
	cfg := DefaultServerConfig()
	data := map[string]any{
		"graphical_targets": []any{
			map[string]any{
				"target_id":      "t1",
				"target_address": "127.0.0.1:5900",
				"config":         map[string]any{"k": "v"},
			},
		},
	}
	if err := applyGraphicalTargets(cfg, data); err != nil {
		t.Fatalf("applyGraphicalTargets: %v", err)
	}
	if len(cfg.GraphicalTargets) != 1 {
		t.Fatalf("expected 1 target, got %d", len(cfg.GraphicalTargets))
	}
	if cfg.GraphicalTargets[0].Config["k"] != "v" {
		t.Fatalf("config table not applied: %+v", cfg.GraphicalTargets[0].Config)
	}

	// Non-list graphical_targets is an error.
	if err := applyGraphicalTargets(cfg, map[string]any{"graphical_targets": "x"}); err == nil {
		t.Fatal("expected list-type error")
	}
}

func TestLoadServerConfigBadTOML(t *testing.T) {
	path := filepath.Join(t.TempDir(), "bad.toml")
	if err := os.WriteFile(path, []byte("this is = = not valid toml ]["), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadServerConfig(path); err == nil {
		t.Fatal("expected TOML parse error")
	}
}

func TestLoadServerConfigMappingError(t *testing.T) {
	path := filepath.Join(t.TempDir(), "extra.toml")
	// Unknown top-level key -> ConfigFromMapping returns an extra-inputs error.
	if err := os.WriteFile(path, []byte("totally_unknown_key = 1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadServerConfig(path); err == nil {
		t.Fatal("expected mapping validation error")
	}
}

func TestLoadServerConfigMissingFile(t *testing.T) {
	if _, err := LoadServerConfig(filepath.Join(t.TempDir(), "nope.toml")); err == nil {
		t.Fatal("expected read error for missing file")
	}
}
