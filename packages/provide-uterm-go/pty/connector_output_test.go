//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"bufio"
	"errors"
	"io"
	"os"
	"strings"
	"testing"
)

// The sink gets the bytes of the program, and its end.
func TestTheOutputGoesToTheSinkToo(t *testing.T) {
	c := makeConn(t, "/bin/sh", []string{"-c", `read -r line; printf '%s\377' "$line"`}, map[string]any{"cols": 90, "rows": 20})
	if cols, rows := c.Size(); cols != 90 || rows != 20 || c.Command() != "/bin/sh" {
		t.Errorf("%d x %d, %s", cols, rows, c.Command())
	}
	if _, err := c.Write([]byte("x")); !errors.Is(err, os.ErrClosed) {
		t.Errorf("wrote to a program that does not run: %v", err)
	}
	output, sink := io.Pipe()
	c.SetOutput(sink)
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Stop(t.Context()) }()
	c.HandleControl("pause")
	if n, err := c.Write([]byte("typed\n")); n != 6 || err != nil {
		t.Errorf("wrote %d: %v", n, err)
	}
	got, err := io.ReadAll(bufio.NewReader(output))
	if err != nil || string(got) != "typed\xff" {
		t.Errorf("%q %v", got, err)
	}
	if screen, _ := c.GetSnapshot()["screen"].(string); !strings.HasPrefix(screen, "typed") {
		t.Errorf("the screen has %q", screen)
	}
}
