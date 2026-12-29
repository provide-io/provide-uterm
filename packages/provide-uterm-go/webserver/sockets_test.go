//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
)

// Whoever has a socket is told that the server ends, and what handles it is waited for.
func TestSocketsEnd(t *testing.T) {
	var sockets Sockets
	open, goOn := make(chan struct{}, 2), make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, handled, err := sockets.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer handled()
		open <- struct{}{}
		_, _, _ = conn.Read(r.Context())
		<-goOn // it stores something, which takes a while
	}))
	defer server.Close()
	url := "ws" + strings.TrimPrefix(server.URL, "http")
	if resp, err := http.Get(server.URL); err != nil || resp.StatusCode != http.StatusUpgradeRequired {
		t.Fatalf("no socket: %+v %v", resp, err)
	} else {
		_ = resp.Body.Close()
	}
	conn, _, err := websocket.Dial(context.Background(), url, nil)
	if err != nil {
		t.Fatal(err)
	}
	<-open
	left := make(chan error, 1)
	go func() {
		_, _, err := conn.Read(context.Background())
		left <- err
	}()
	if sockets.End(20 * time.Millisecond) {
		t.Error("it says that nothing handles the socket")
	}
	if err := <-left; websocket.CloseStatus(err) != websocket.StatusServiceRestart {
		t.Errorf("told %v", err)
	}
	close(goOn)
	if !sockets.End(time.Minute) {
		t.Error("it is still handled")
	}
	_, resp, err := websocket.Dial(context.Background(), url, nil)
	if err == nil || resp.StatusCode != http.StatusServiceUnavailable {
		t.Errorf("a server that ends takes a socket: %+v %v", resp, err)
	}
}

// lateWriter is what answers a request while the server begins to end.
type lateWriter struct {
	http.ResponseWriter
	sockets *Sockets
}

func (w lateWriter) Unwrap() http.ResponseWriter { return w.ResponseWriter }

func (w lateWriter) WriteHeader(status int) {
	w.sockets.mu.Lock()
	w.sockets.ended = true
	w.sockets.mu.Unlock()
	w.ResponseWriter.WriteHeader(status)
}

// A socket that opens while the server begins to end is told as well.
func TestSocketsThatComeLate(t *testing.T) {
	var sockets Sockets
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, handled, err := sockets.Accept(lateWriter{w, &sockets}, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		defer handled()
		_, _, _ = conn.Read(r.Context())
	}))
	defer server.Close()
	conn, _, err := websocket.Dial(context.Background(), "ws"+strings.TrimPrefix(server.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	if _, _, err := conn.Read(ctx); websocket.CloseStatus(err) != websocket.StatusServiceRestart || errors.Is(err, context.DeadlineExceeded) {
		t.Errorf("told %v", err)
	}
	if !sockets.End(time.Minute) {
		t.Error("it is still handled")
	}
}

// Somebody who does not answer is not waited for as long as the library would.
func TestSocketsOfWhoeverIsSilent(t *testing.T) {
	var sockets Sockets
	open := make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, handled, err := sockets.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		defer handled()
		close(open)
		_, _, _ = conn.Read(r.Context())
	}))
	defer server.Close()
	conn, _, err := websocket.Dial(context.Background(), "ws"+strings.TrimPrefix(server.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.CloseNow() //nolint:errcheck // it is over
	<-open
	started := time.Now()
	if !sockets.End(time.Minute) || time.Since(started) > 4*time.Second {
		t.Errorf("waited for %v", time.Since(started))
	}
}

// Whoever hangs up without a goodbye leaves nothing open: the socket is closed here, too.
func TestASocketIsClosedOnceNothingHandlesIt(t *testing.T) {
	var sockets Sockets
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, handled, err := sockets.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		defer handled()
		_, _, _ = conn.Read(r.Context())
	}))
	defer server.Close()
	line, err := net.Dial("tcp", server.Listener.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = line.Close() }()
	_, _ = line.Write([]byte("GET / HTTP/1.1\r\nHost: here\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n" +
		"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"))
	if _, err := line.Read(make([]byte, 1)); err != nil {
		t.Fatal(err)
	}
	_ = line.(*net.TCPConn).CloseWrite()
	_ = line.SetReadDeadline(time.Now().Add(2 * time.Second))
	if _, err := io.Copy(io.Discard, line); err != nil {
		t.Errorf("it is open: %v", err)
	}
}
