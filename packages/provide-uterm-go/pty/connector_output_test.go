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
	"time"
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

// macOS gives a program that ends 0.6 s for its output to be read, then may drop
// it, unless somebody else has the terminal open as well.
func TestNothingIsLostWhileTheReaderIsHeldUp(t *testing.T) {
	child, err := spawnPTY("/bin/echo", []string{"hi"}, nil, nil, 80, 24)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = child.master.Close() }()
	go child.reap(make(chan struct{}))
	time.Sleep(time.Second)
	got := make([]byte, 10)
	if n, err := child.master.Read(got); string(got[:n]) != "hi\r\n" {
		t.Errorf("%q %v", got[:n], err)
	}
}

// A program whose output nobody reads can still be stopped after it has ended.
func TestStoppingAProgramThatNobodyReads(t *testing.T) {
	child, err := spawnPTY("/bin/echo", []string{"hi"}, nil, nil, 80, 24)
	if err != nil {
		t.Fatal(err)
	}
	c := makeConn(t, "/bin/echo", nil, nil)
	c.master, c.child, c.waitDone = child.master, child, make(chan struct{})
	go child.reap(c.waitDone)
	time.Sleep(100 * time.Millisecond)
	begun := time.Now()
	_ = c.Stop(t.Context())
	if took := time.Since(begun); took > stopGraceWindow/2 {
		t.Errorf("took %s", took)
	}
}
