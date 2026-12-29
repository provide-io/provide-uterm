//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// devTokenPathEnv names the variable the dev IdP reads its token path from.
const devTokenPathEnv = "UTERM_DEV_TOKEN_PATH"

// TestMain gives the whole suite a dev token path in a directory of its own,
// removed afterwards. A test that needs a particular path still sets one.
func TestMain(m *testing.M) {
	os.Exit(runWithOwnDevToken(m))
}

func runWithOwnDevToken(m *testing.M) int {
	dir, err := os.MkdirTemp("", "uterm-cli-test-")
	if err != nil {
		_, _ = os.Stderr.WriteString("cli tests: no temporary directory: " + err.Error() + "\n")
		return 1
	}
	defer func() { _ = os.RemoveAll(dir) }()
	if err := os.Setenv(devTokenPathEnv, filepath.Join(dir, "dev_token")); err != nil {
		_, _ = os.Stderr.WriteString("cli tests: " + err.Error() + "\n")
		return 1
	}
	return m.Run()
}

// TestSuiteNeverUsesTheDevelopersDevToken holds the suite to a token path of
// its own. Several tests here start a server in dev_token mode, which mints a
// token and writes it; with no path set that is ~/.cache/uterm/dev_token, the
// file a developer's running server and clients read.
func TestSuiteNeverUsesTheDevelopersDevToken(t *testing.T) {
	path := os.Getenv(devTokenPathEnv)
	if path == "" {
		t.Fatalf("%s is unset: a dev_token server would write the developer's own token", devTokenPathEnv)
	}
	home, err := os.UserHomeDir()
	if err == nil && strings.HasPrefix(filepath.Clean(path), filepath.Clean(home)+string(filepath.Separator)) {
		t.Fatalf("%s = %q is under the home directory", devTokenPathEnv, path)
	}
}
