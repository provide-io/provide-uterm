//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"context"
	"net"
	"net/http"
	"testing"
	"time"
)

func listener(t *testing.T) net.Listener {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	return ln
}

// A request that never ends is ended when the server has waited for it long enough.
func TestShutdownEndsWhatDoesNotEnd(t *testing.T) {
	open := make(chan struct{})
	ended := make(chan struct{})
	server := New(&http.Server{ReadHeaderTimeout: time.Second, Handler: http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		close(open)
		<-r.Context().Done()
		close(ended)
	})})
	ln := listener(t)
	go func() { _ = server.Serve(ln) }()
	go func() {
		if resp, err := http.Get("http://" + ln.Addr().String()); err == nil {
			_ = resp.Body.Close()
		}
	}()
	<-open
	started := time.Now()
	server.Shutdown(50 * time.Millisecond)
	if waited := time.Since(started); waited < 50*time.Millisecond || waited > 5*time.Second {
		t.Errorf("waited for %v", waited)
	}
	select {
	case <-ended:
	case <-time.After(5 * time.Second):
		t.Error("the request goes on")
	}
}

func TestServe(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	server := &http.Server{ReadHeaderTimeout: time.Second}
	go func() { done <- Serve(ctx, server, listener(t)) }()
	cancel()
	if err := <-done; err != nil {
		t.Errorf("a server that is told to end: %v", err)
	}
	ln := listener(t)
	_ = ln.Close()
	if err := Serve(context.Background(), &http.Server{ReadHeaderTimeout: time.Second}, ln); err == nil {
		t.Error("a server that cannot serve says nothing")
	}
}

// A browser opens connections ahead, which may never carry a request.
func TestAConnectionWithoutARequestHoldsUpNobody(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	ctx, stop := context.WithCancel(t.Context())
	served := make(chan error, 1)
	go func() { served <- Serve(ctx, &http.Server{ReadHeaderTimeout: time.Minute}, ln) }()
	ahead, err := net.Dial("tcp", ln.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = ahead.Close() }()
	time.Sleep(50 * time.Millisecond) // until it is accepted
	stop()
	began := time.Now()
	if err := <-served; err != nil {
		t.Error(err)
	}
	if took := time.Since(began); took > time.Second {
		t.Errorf("it took %s", took)
	}
	// One that was taken as the server began to end.
	server := New(&http.Server{ReadHeaderTimeout: time.Minute})
	server.Shutdown(time.Second)
	ours, theirs := net.Pipe()
	server.ConnState(ours, http.StateNew)
	if _, err := theirs.Read(make([]byte, 1)); err == nil {
		t.Error("it is open")
	}
}
