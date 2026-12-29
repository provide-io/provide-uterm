//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sharedcorpus

import (
	"path/filepath"
	"testing"
)

// failing keeps that a test has failed.
type failing struct {
	testing.TB
	fatal, failed int
}

func (*failing) Helper()                 {}
func (f *failing) Fatal(...any)          { f.fatal++ }
func (f *failing) Errorf(string, ...any) { f.failed++ }

func TestRead(t *testing.T) {
	var corpus struct{ Buckets []any }
	if Read(t, "ratelimit", &corpus); len(corpus.Buckets) == 0 {
		t.Error("nothing was read")
	}
	f := &failing{}
	if Read(f, "no such", &corpus); f.fatal != 1 {
		t.Error("one that is not there is none")
	}
	t.Setenv("UTERM_TEST_REPO_ROOT", "")
	t.Chdir("/")
	if Path(f, "x"); f.fatal != 2 {
		t.Error("the corpora are found from within the module")
	}
}

func TestSame(t *testing.T) {
	f := &failing{}
	Same(f, "a number", 1, 1.0)
	if Same(f, "nothing", nil, map[string]any(nil)); f.failed != 0 {
		t.Error("they are the same")
	}
	if Same(f, "lists", []int{1}, []int{2}); f.failed != 1 {
		t.Error("they are not the same")
	}
	if Same(f, "what is no JSON", func() {}, nil); f.fatal != 1 {
		t.Error("it has no JSON")
	}
}

// Gremlins copies only the Go module. Its tests use the original checkout's
// shared fixtures even though the copied module has no TypeScript neighbour.
func TestIsolatedModule(t *testing.T) {
	root, err := filepath.Abs(RepoRoot(t))
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("UTERM_TEST_REPO_ROOT", root)
	t.Chdir(t.TempDir())
	var corpus struct{ Buckets []any }
	Read(t, "ratelimit", &corpus)
	if len(corpus.Buckets) == 0 {
		t.Fatal("empty rate limit corpus")
	}
}
