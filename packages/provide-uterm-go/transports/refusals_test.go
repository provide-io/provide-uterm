//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestWhetherAHandshakeWasRefused(t *testing.T) {
	for status, refused := range map[int]bool{401: true, 403: true, 404: true, 200: false, 500: false} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(status) }))
		err := NewWebSocketTransport().Connect(t.Context(), "", 0, ConnectOptions{WS: WSOptions{URL: "ws" + strings.TrimPrefix(server.URL, "http")}})
		server.Close()
		var answered *HandshakeError
		if !errors.As(err, &answered) || answered.Status != status || answered.Refused() != refused || errors.Unwrap(answered) == nil {
			t.Errorf("%d: %v", status, err)
		}
	}
}

// A file that is not there may be there later; one that is no list of hosts stays that.
func TestWhichKnownHostsAreNoUse(t *testing.T) {
	garbled := filepath.Join(t.TempDir(), "known_hosts")
	if err := os.WriteFile(garbled, []byte("host ssh-ed25519 !!\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	for path, useless := range map[string]bool{garbled: true, garbled + ".none": false} {
		_, err := hostKeyCallback(SSHOptions{KnownHostsFiles: []string{path}})
		var settings *SettingsError
		if err == nil || errors.As(err, &settings) != useless || useless && errors.Unwrap(settings) == nil {
			t.Errorf("%s: %v", path, err)
		}
	}
}

// A server that takes the connection and says nothing is given up on, when the time is
// over or nobody wants it any more.
func TestAnSSHServerThatSaysNothing(t *testing.T) {
	mute, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = mute.Close() }()
	dial := func(ctx context.Context, timeout time.Duration) error {
		return NewSSHTransport().Connect(ctx, "127.0.0.1", mute.Addr().(*net.TCPAddr).Port, ConnectOptions{
			Timeout: timeout, SSH: SSHOptions{User: "u", Password: "p", InsecureSkipHostKeyVerify: true},
		})
	}
	if err := dial(t.Context(), 50*time.Millisecond); !errors.Is(err, context.DeadlineExceeded) {
		t.Errorf("late: %v", err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	time.AfterFunc(50*time.Millisecond, cancel)
	if err := dial(ctx, time.Hour); !errors.Is(err, context.Canceled) {
		t.Errorf("unwanted: %v", err)
	}
}
