//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package sharedcorpus reads the corpora that the reference writes for all ports, for the
// tests that replay them.
package sharedcorpus

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

// Path is the file of that name beside the corpora.
func Path(t testing.TB, name string) string {
	t.Helper()
	return filepath.Join(RepoRoot(t), "packages", "provide-uterm-ts", "testdata", name)
}

// RepoRoot finds the checkout containing the test fixtures. Gremlins copies
// just the Go module, so the gate passes the original root to its workers.
func RepoRoot(t testing.TB) string {
	t.Helper()
	if root := os.Getenv("UTERM_TEST_REPO_ROOT"); root != "" {
		return root
	}
	for up := "."; ; up = filepath.Join("..", up) {
		if _, err := os.Stat(filepath.Join(up, "go.mod")); err == nil {
			return filepath.Join(up, "..", "..")
		}
		if at, _ := filepath.Abs(up); filepath.Dir(at) == at {
			t.Fatal("not within the module")
			return ""
		}
	}
}

// Read decodes a whole corpus.
func Read(t testing.TB, name string, into any) {
	t.Helper()
	raw, err := os.ReadFile(Path(t, name+"_golden.json"))
	if err == nil {
		err = json.Unmarshal(raw, into)
	}
	if err != nil {
		t.Fatal(err)
	}
}

// Same holds what JSON makes of got to want.
func Same(t testing.TB, what string, got, want any) {
	t.Helper()
	if got, want := plain(t, got), plain(t, want); !reflect.DeepEqual(got, want) {
		said, _ := json.Marshal(got)
		wanted, _ := json.Marshal(want)
		t.Errorf("%s:\n got %s\nwant %s", what, said, wanted)
	}
}

func plain(t testing.TB, value any) (read any) {
	t.Helper()
	said, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
		return nil
	}
	decoder := json.NewDecoder(bytes.NewReader(said))
	_ = decoder.Decode(&read) // which was just written
	return read
}
