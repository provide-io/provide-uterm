//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sqlite

import (
	"context"
	"errors"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"strings"
	"testing"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
)

// filesAfter are the files in dir, and who may use them, while a database is open at url.
func filesAfter(t *testing.T, url, dir string) map[string]fs.FileMode {
	t.Helper()
	engine := New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: url})
	if err := engine.Migrate(context.Background()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = engine.Close(context.Background()) }()
	found := map[string]fs.FileMode{}
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, each := range entries {
		info, err := each.Info()
		if err != nil {
			t.Fatal(err)
		}
		found[each.Name()] = info.Mode().Perm()
	}
	return found
}

func ownersAlone(name string) map[string]fs.FileMode {
	return map[string]fs.FileMode{name: 0o600, name + "-wal": 0o600, name + "-shm": 0o600}
}

// TestADatabaseIsItsOwnersAlone: what a database holds is for nobody else to read, and it
// is the file that its setting names, whatever is in the name.
func TestADatabaseIsItsOwnersAlone(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	for _, name := range []string{"plane.db", "who? me#1 %41.db", "file:plane.db"} {
		dir := t.TempDir()
		if got := filesAfter(t, filepath.Join(dir, name), dir); !maps.Equal(got, ownersAlone(name)) {
			t.Errorf("%s: %v", name, got)
		}
	}
	if got := filesAfter(t, "~/deep/plane.db", filepath.Join(home, "deep")); !maps.Equal(got, ownersAlone("plane.db")) {
		t.Errorf("at home: %v", got)
	}
}

func TestADatabaseThatCannotBeMade(t *testing.T) {
	engine := New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: filepath.Join(t.TempDir(), strings.Repeat("long", 100))})
	var failed *ConnectionError
	if err := engine.Open(context.Background()); !errors.As(err, &failed) {
		t.Errorf("%v", err)
	}
}

func TestADatabaseThatOthersCouldReadIsTakenFromThem(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "plane.db")
	filesAfter(t, path, dir)
	for _, each := range []string{path, path + "-wal", path + "-shm"} {
		if err := os.WriteFile(each, nil, 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.Chmod(each, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if got := filesAfter(t, path, dir); !maps.Equal(got, ownersAlone("plane.db")) {
		t.Errorf("%v", got)
	}
}
