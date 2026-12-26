//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"io"
	"net"
	"slices"
	"strings"
	"testing"

	"github.com/spf13/pflag"
)

func freePort(t *testing.T) int {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("free port: %v", err)
	}
	defer ln.Close() //nolint:errcheck
	return ln.Addr().(*net.TCPAddr).Port
}

func plainListen(port int) listenOptions {
	return listenOptions{WSURL: "ws://x/ws", Bind: "127.0.0.1", Port: port, ColorMode: "passthrough", TextEncoding: "latin-1"}
}

func TestListenRefuses(t *testing.T) {
	busy, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = busy.Close() }()
	for want, change := range map[string]func(*listenOptions){
		"--port must be non-zero": func(o *listenOptions) { o.Port = 0 },
		"--color-mode must be":    func(o *listenOptions) { o.ColorMode = "neon" },
		"--text-encoding must be": func(o *listenOptions) { o.TextEncoding = "utf-7" },
		"non-loopback":            func(o *listenOptions) { o.Bind = "0.0.0.0" },
		"in use":                  func(o *listenOptions) { o.Port = busy.Addr().(*net.TCPAddr).Port },
	} {
		opts := plainListen(1)
		change(&opts)
		if err := runListen(t.Context(), opts, io.Discard); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%v, want %s", err, want)
		}
	}
}

// `uterm listen` is a telnet gateway alone, and has to be told where to listen.
func TestListenCommand(t *testing.T) {
	var out, errw bytes.Buffer
	if code := Execute([]string{"listen", "ws://x/ws", "--port", "0", "--no-iac-negotiate"}, &out, &errw); code == 0 ||
		!strings.Contains(errw.String()+out.String(), "--port must be non-zero") {
		t.Errorf("%d: %s%s", code, &out, &errw)
	}
	flags := []string{}
	newListenCmd().Flags().VisitAll(func(f *pflag.Flag) { flags = append(flags, f.Name) })
	if want := []string{"allow-unauthenticated-telnet", "bind", "color-mode", "no-iac-negotiate", "port", "text-encoding"}; !slices.Equal(flags, want) {
		t.Errorf("it has %v, want %v", flags, want)
	}
}
