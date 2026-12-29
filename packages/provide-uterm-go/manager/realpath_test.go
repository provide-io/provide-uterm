//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"os"
	"path/filepath"
	"testing"
)

// A path is followed to where it leads, also when nothing is there yet: what is put there
// later is not to be started from outside the sandbox.
func TestRealpathFollowsEveryLink(t *testing.T) {
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	for _, dir := range []string{"a/b", "other"} {
		if err := os.MkdirAll(filepath.Join(root, dir), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	for name, target := range map[string]string{
		"near": "a/b", "far": filepath.Join(root, "other"), "a/up": "../other", "nowhere": "other/missing.yaml",
		"twice": "near/..", "round": "circle", "circle": "round",
	} {
		if err := os.Symlink(target, filepath.Join(root, name)); err != nil {
			t.Fatal(err)
		}
	}
	for path, want := range map[string]string{
		"a/b/./x.yaml": "a/b/x.yaml", "near/x.yaml": "a/b/x.yaml", "far//x.yaml": "other/x.yaml",
		"a/up/x.yaml": "other/x.yaml", "nowhere": "other/missing.yaml", "near/../x.yaml": "a/x.yaml",
		"twice/x.yaml": "a/x.yaml", "missing/../x.yaml": "x.yaml",
	} {
		got, err := realpath(root + "/" + path)
		if err != nil || got != filepath.Join(root, want) {
			t.Errorf("%s leads to %q (%v), want %q", path, got, err, want)
		}
	}
	if got, err := realpath(root + "/round"); err != nil || filepath.Dir(got) != root {
		t.Errorf("a circle leads to %q (%v)", got, err)
	}
	t.Chdir(root)
	if got, err := realpath("near"); err != nil || got != filepath.Join(root, "a/b") {
		t.Errorf("a relative path leads to %q (%v)", got, err)
	}
	if got, err := realpath("a\x00b"); err == nil {
		t.Errorf("a zero byte leads to %q", got)
	}
}
