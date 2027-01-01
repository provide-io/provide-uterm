//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestWorkerCLI(t *testing.T) {
	dir, err := os.MkdirTemp("", "ut")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = os.RemoveAll(dir) }()
	path := filepath.Join(dir, "local")
	if code := Execute([]string{"worker", "--id", "x", "--socket", path, "--cols", "82", "--rows", "28", "--env", "VALUE=abc,def", "--cwd", dir, "--", "/usr/bin/true"}, io.Discard, io.Discard); code != 0 {
		t.Fatalf("worker exit %d", code)
	}
	for _, args := range [][]string{
		{"worker", "--id", "x", "--socket", path, "--env", "bad", "--", "true"},
		{"worker", "--id", "x", "--socket", path, "--env", "A=B", "--env", "A=C", "--", "true"},
		{"worker", "--id", "x", "--socket", path, "--cols", "0", "--", "true"},
		{"attach", "--socket", path, "--cols", "55"},
		{"worker"}, {"attach"}, {"attach", "--socket", path, "unexpected"}, {"attach", "--socket", path},
		{"worker", "--id", "x", "--socket", path, "/bin/sh"},
		{"worker", "--id", "x", "--socket", path, "--"},
		{"worker", "--id", "x", "--socket", path, "--token-file", path, "--", "true"},
		{"worker", "--id", "x", "--socket", path, "--token", "x", "--", "true"},
		{"worker", "--id", "x", "--socket", path, "--server=", "--", "true"},
		{"worker", "--id", "x", "--socket", path, "--server", "https://localhost", "--token-file", path, "--", "true"},
		{"worker", "--id", "bad/", "--socket", path, "--", "true"},
	} {
		if code := Execute(args, io.Discard, io.Discard); code == 0 {
			t.Fatalf("accepted %q", args)
		}
	}
	if _, err := readWorkerToken(dir); err == nil {
		t.Fatal("accepted directory")
	}
	if err := os.Symlink(path, path+".link"); err != nil {
		t.Fatal(err)
	}
	for _, data := range []string{"", strings.Repeat("x", 8195), "ok\n\n", "ok\r", "ok ", "ok\r\n"} {
		if err = os.WriteFile(path, []byte(data), 0600); err != nil {
			t.Fatal(err)
		}
		token, err := readWorkerToken(path)
		if (err == nil) != (data == "ok\r\n") || (err == nil && token != "ok") {
			t.Fatal("wrong token handling")
		}
		if _, err = readWorkerToken(path + ".link"); err == nil {
			t.Fatal("accepted symlink")
		}
	}
	if Execute([]string{"worker", "--id", "bad/", "--socket", path, "--server", "https://localhost", "--token-file", path, "--", "true"}, io.Discard, io.Discard) == 0 {
		t.Fatal("invalid worker ID accepted")
	}
}

func TestAttachLocalKeys(t *testing.T) {
	for _, input := range []string{"d\x1dignored", "d", "\x1d"} {
		r, w, err := os.Pipe()
		if err != nil {
			t.Fatal(err)
		}
		if _, err = io.WriteString(w, input); err != nil {
			t.Fatal(err)
		}
		_ = w.Close()
		ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
		c, peer := net.Pipe()
		output := make(chan string, 1)
		go func() {
			_, _ = io.WriteString(peer, "ready")
			data, _ := io.ReadAll(peer)
			output <- string(data)
			_ = peer.Close()
		}()
		var diagnostics bytes.Buffer
		if err = attachTerminal(ctx, c, r, new(bytes.Buffer), &diagnostics); err != nil {
			t.Fatal(err)
		}
		if diagnostics.Len() != 0 {
			t.Fatalf("local detach diagnostic: %s", diagnostics.String())
		}
		if ctx.Err() != nil {
			t.Fatal("detach timed out")
		}
		cancel()
		_ = r.Close()
		if got := <-output; got != strings.Split(input, "\x1d")[0] {
			t.Errorf("program got %q", got)
		}
	}
}
