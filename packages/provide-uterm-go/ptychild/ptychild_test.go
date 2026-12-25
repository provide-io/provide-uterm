//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package ptychild

import (
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

var errNo = errors.New("no")

// The program finds the terminal as it was set up, and what it writes at its end
// is there when somebody gets to it.
func TestAProgramAndItsTerminal(t *testing.T) {
	c := exec.Command("/bin/sh", "-c", "stty size </dev/tty; ps -o tty= -p $$ | tr -d ' ?'")
	master, err := Start(c, func(terminal *os.File) error {
		return Size(terminal, 1<<16, -1)
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = master.Close() }()
	time.Sleep(time.Second)
	got, _ := io.ReadAll(master) // Linux fails the read, macOS ends it
	lines := strings.Fields(string(got))
	if len(lines) != 3 || lines[0] != "0" || lines[1] != "65535" {
		t.Errorf("%q", got)
	}
	if err := c.Wait(); err != nil {
		t.Error(err)
	}
}

func TestWhatCannotBeStarted(t *testing.T) {
	saved := open
	t.Cleanup(func() { open = saved })
	marker := filepath.Join(t.TempDir(), "ran")
	if _, err := Start(exec.Command("/usr/bin/touch", marker), func(*os.File) error { return errNo }); !errors.Is(err, errNo) {
		t.Errorf("a terminal that cannot be set up: %v", err)
	}
	open = func() (*os.File, *os.File, error) { return nil, nil, errNo }
	if _, err := Start(exec.Command("/usr/bin/touch", marker), nil); !errors.Is(err, errNo) {
		t.Errorf("no terminal: %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Error("it ran")
	}
	open = saved
	if _, err := Start(exec.Command("/no/such/program"), nil); !errors.Is(err, os.ErrNotExist) {
		t.Errorf("no program: %v", err)
	}
}
