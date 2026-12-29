//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sqlite_test

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/sqlite"
)

// TestDatabaseURLCorpus replays controlplane_golden.json § database_url, which
// the reference recorded.
func TestDatabaseURLCorpus(t *testing.T) {
	t.Parallel()
	raw, err := os.ReadFile("../../../provide-uterm-ts/testdata/controlplane_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			URL         string
			Path, Error *string
		} `json:"database_url"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		got, err := sqlite.ResolveDatabasePath(row.URL)
		if row.Path == nil {
			if err == nil || err.Error() != *row.Error {
				t.Errorf("%q = %q, %v, want %s", row.URL, got, err, *row.Error)
			}
		} else if err != nil || got != *row.Path {
			t.Errorf("%q = %q, %v, want %q", row.URL, got, err, *row.Path)
		}
	}
}

// What the corpus does not say.
func TestResolveDatabasePathVariants(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ url, want string }{
		{"sqlite:", ":memory:"},
		{"C:/db/cp.db", "C:/db/cp.db"},
		{"sqlite:///C:", "C:"},
		{"sqlite:///a%20b/%C3%A9.db", "/a b/\u00e9.db"},
		// An escape is decoded once, and an incomplete one is left alone.
		{"sqlite:///%25zz", "/%zz"},
		{"sqlite:///%2541", "/%41"},
		{"sqlite:///%4", "/%4"},
		{"sqlite:///%zz", "/%zz"},
	} {
		if got, err := sqlite.ResolveDatabasePath(tc.url); got != tc.want || err != nil {
			t.Errorf("ResolveDatabasePath(%q) = %q, %v, want %q", tc.url, got, err, tc.want)
		}
	}
}

// Another database's URL is a mistake, not a file: taken as a path it made
// directories named after its password, and an empty database in them.
func TestOpenRefusesAURLThatNamesNoFile(t *testing.T) {
	t.Chdir(t.TempDir())
	for _, url := range []string{
		"postgres://user:hunter2@host/db",           // pragma: allowlist secret
		"postgresql+asyncpg://user:hunter2@host/db", // pragma: allowlist secret
		"postgres://user:hunter2%zz@ho st/db",       // pragma: allowlist secret
		"MYSQL://hunter2",
		"file:///hunter2.db",
		"sqlite3:///hunter2.db",
		" sqlite:///hunter2.db",
		"://hunter2",
		// A host, almost always written for a path.
		"sqlite://hunter2/cp.db",
		"sqlite://hunter2.db",
		"sqlite:///hunter2%ff",
	} {
		err := sqlite.New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: url}).Open(context.Background())
		var refused *sqlite.ConnectionError
		if !errors.As(err, &refused) || !strings.Contains(err.Error(), "sqlite:///path/to/db") {
			t.Errorf("%q: %v", url, err)
		} else if strings.Contains(err.Error(), "hunter2") {
			t.Errorf("%q is repeated: %v", url, err)
		}
	}
	if left, err := os.ReadDir("."); err != nil || len(left) != 0 {
		t.Errorf("left behind %v, %v", left, err)
	}
}

func TestOpenCreatesParentDir(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	nested := filepath.Join(dir, "nested", "deep", "cp.db")
	e := sqlite.New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: nested})
	ctx := context.Background()
	if err := e.Open(ctx); err != nil {
		t.Fatalf("open: %v", err)
	}
	// A second Open is a no-op (idempotent).
	if err := e.Open(ctx); err != nil {
		t.Fatalf("second open: %v", err)
	}
	if err := e.Migrate(ctx); err != nil {
		t.Fatalf("migrate: %v", err)
	}
	_ = e.Close(ctx)
	// A second Close is a no-op.
	if err := e.Close(ctx); err != nil {
		t.Fatalf("second close: %v", err)
	}
}

func TestOpenFailsWhenPathIsADirectory(t *testing.T) {
	t.Parallel()
	// A directory cannot be opened as a SQLite file: db.Conn fails, which the
	// connection layer reports as a ConnectionError.
	dir := t.TempDir()
	e := sqlite.New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: dir})
	if err := e.Open(context.Background()); err == nil {
		t.Fatal("expected Open to fail when the path is a directory")
	}
}

func TestMemoryURLSkipsWAL(t *testing.T) {
	t.Parallel()
	e := sqlite.New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: ":memory:"})
	ctx := context.Background()
	if err := e.Migrate(ctx); err != nil {
		t.Fatalf("migrate in-memory: %v", err)
	}
	tx, err := e.Begin(ctx)
	if err != nil {
		t.Fatalf("begin in-memory: %v", err)
	}
	rec := cp.SessionRecord{
		SessionID: "s1", DisplayName: "n", ConnectorType: "pty", Visibility: "private", LifecycleState: "waiting",
	}
	if err := e.SessionStore(tx).Upsert(ctx, rec); err != nil {
		t.Fatal(err)
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}
	_ = e.Close(ctx)
}

func TestBeginReleasesLockAcrossTransactions(t *testing.T) {
	t.Parallel()
	e, _ := newPlaneWithPath(t)
	ctx := context.Background()
	// Commit and rollback both release the tx-lock; otherwise the next Begin
	// would block forever.
	tx, _ := e.Begin(ctx)
	_ = tx.Rollback(ctx)
	tx2, _ := e.Begin(ctx)
	_ = tx2.Commit(ctx)
	tx3, _ := e.Begin(ctx)
	_ = tx3.Rollback(ctx)
}

func TestTransactionIdempotent(t *testing.T) {
	t.Parallel()
	e, _ := newPlaneWithPath(t)
	ctx := context.Background()
	tx, _ := e.Begin(ctx)
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}
	// Second commit hits the closed early-exit.
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}
	tx2, _ := e.Begin(ctx)
	if err := tx2.Rollback(ctx); err != nil {
		t.Fatal(err)
	}
	// Second rollback hits the closed early-exit.
	if err := tx2.Rollback(ctx); err != nil {
		t.Fatal(err)
	}
}
