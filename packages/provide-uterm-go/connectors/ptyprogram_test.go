//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"os"
	"os/user"
	"strings"
	"testing"
)

func startedPTY(t *testing.T, config map[string]any) Connector {
	t.Helper()
	c, err := Build("s1", "Session", "pty", config)
	if err != nil {
		t.Fatal(err)
	}
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = c.Stop(t.Context()) })
	return c
}

func shows(c Connector, text string) func() bool {
	return func() bool { return strings.Contains(c.Snapshot().Screen, text) }
}

func TestAPTYSessionIsTheProgramsTerminal(t *testing.T) {
	c := startedPTY(t, map[string]any{
		"command": "/bin/sh", "args": []any{"-c", `stty size; echo "$GIVEN"; read -r line; echo "got $line"`},
		"env": map[string]any{"GIVEN": "its environment"}, "cols": 100, "rows": 30,
	})
	eventually(t, "the size", shows(c, "30 100"))
	eventually(t, "the environment", shows(c, "its environment"))
	// Whoever holds a hijack types into a session that is paused.
	if err := c.HandleControl("pause"); err != nil {
		t.Fatal(err)
	}
	if err := c.HandleInput(t.Context(), "this\n"); err != nil {
		t.Fatal(err)
	}
	eventually(t, "the answer", shows(c, "got this"))
	eventually(t, "the end", func() bool { return !c.IsConnected() })
	if !strings.Contains(c.Analysis(), "upstream: /bin/sh") {
		t.Error(c.Analysis())
	}
}

func TestAPTYSessionCanBeStartedAgain(t *testing.T) {
	c := startedPTY(t, map[string]any{"command": "/bin/cat"})
	for _, line := range []string{"first", "second"} {
		if err := c.HandleInput(t.Context(), line+"\n"); err != nil {
			t.Fatal(err)
		}
		eventually(t, line, shows(c, line))
		if err := c.Stop(t.Context()); err != nil || c.IsConnected() {
			t.Fatal(err)
		}
		if err := c.Start(t.Context()); err != nil {
			t.Fatal(err)
		}
	}
	if shows(c, "second")() {
		t.Error("a new program begins with an empty screen")
	}
}

func TestAPTYSessionThatCannotBe(t *testing.T) {
	for name, config := range map[string]map[string]any{
		"no command":      {},
		"a relative path": {"command": "sh"},
		"an unknown key":  {"command": "/bin/sh", "shell": true},
	} {
		if c, err := Build("s1", "Session", "pty", config); err == nil || c != nil {
			t.Errorf("%s: %v %v", name, c, err)
		}
	}
	c, err := Build("s1", "Session", "pty", map[string]any{"command": "/no/such/program"})
	if err != nil {
		t.Fatal(err)
	}
	if err := c.Start(t.Context()); err == nil || c.IsConnected() {
		t.Errorf("started %v", err)
	}
}

// Only root can become somebody else.
func TestAPTYSessionRunsAsTheUserItNames(t *testing.T) {
	nobody, err := user.Lookup("nobody")
	if err != nil {
		t.Skip("no user to become")
	}
	c, err := Build("s1", "Session", "pty", map[string]any{
		"command": "/bin/sh", "args": []any{"-c", `echo "I am $(id -u)."; sleep 60`}, "username": "nobody",
	})
	if err != nil {
		t.Fatal(err)
	}
	err = c.Start(t.Context())
	defer func() { _ = c.Stop(t.Context()) }()
	if os.Geteuid() != 0 {
		if err == nil {
			t.Error("started without being root")
		}
		return
	}
	if err != nil {
		t.Fatal(err)
	}
	eventually(t, "the user", shows(c, "I am "+nobody.Uid+"."))
}
