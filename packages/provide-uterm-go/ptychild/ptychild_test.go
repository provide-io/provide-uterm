//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package ptychild

import (
	"encoding/json"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

var errNo = errors.New("no")

// The program finds the terminal as it was set up, and what it writes at its end
// is there when somebody gets to it.
func TestAProgramAndItsTerminal(t *testing.T) {
	c := exec.Command("/bin/sh", "-c", "stty size </dev/tty; ps -o tty= -p $$ | tr -d ' ?'")
	master, done, err := Start(c, func(terminal *os.File) error {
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
	if err := <-done; err != nil {
		t.Error(err)
	}
}

func TestWhatCannotBeStarted(t *testing.T) {
	saved := open
	t.Cleanup(func() { open = saved })
	marker := filepath.Join(t.TempDir(), "ran")
	if _, _, err := Start(exec.Command("/usr/bin/touch", marker), func(*os.File) error { return errNo }); !errors.Is(err, errNo) {
		t.Errorf("a terminal that cannot be set up: %v", err)
	}
	open = func() (*os.File, *os.File, error) { return nil, nil, errNo }
	if _, _, err := Start(exec.Command("/usr/bin/touch", marker), nil); !errors.Is(err, errNo) {
		t.Errorf("no terminal: %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Error("it ran")
	}
	open = saved
	if _, _, err := Start(exec.Command("/no/such/program"), nil); !errors.Is(err, os.ErrNotExist) {
		t.Errorf("no program: %v", err)
	}
}

// After the program ends, a leftover writer must not hold the terminal open.
func TestLastOutputPrecedesEOFWithABackgroundWriter(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "pty_shutdown.json"))
	if err != nil {
		t.Fatal(err)
	}
	var shutdown struct {
		Writer struct{ Script, Output string } `json:"background_writer"`
	}
	if err := json.Unmarshal(raw, &shutdown); err != nil {
		t.Fatal(err)
	}
	if shutdown.Writer.Script == "" || shutdown.Writer.Output == "" {
		t.Fatal("missing background writer case")
	}
	c := exec.Command("/bin/sh", "-c", shutdown.Writer.Script)
	master, done, err := Start(c, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = master.Close() }()
	read := make(chan string, 1)
	go func() {
		got, _ := io.ReadAll(master)
		read <- string(got)
	}()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	select {
	case got := <-read:
		if got != shutdown.Writer.Output {
			t.Fatalf("final output = %q", got)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("terminal stayed open after the program exited")
	}
}
