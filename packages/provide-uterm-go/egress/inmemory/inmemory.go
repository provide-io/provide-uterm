//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package inmemory is a webhook for tests that is asked without a real connection. In the
// product each question is a connection of its own, and thousands of them in one test would
// use up this machine's ports.
package inmemory

import (
	"context"
	"net"
	"net/http"
	"sync"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// URL is where a webhook of [Webhook] is, for whoever goes there by its guard.
const URL = "http://127.0.0.1"

// Webhook starts a webhook that answers by handler until t ends, and returns the guard that
// leads to it.
func Webhook(t testing.TB, handler http.Handler) *egress.Guard {
	t.Helper()
	line := &pipes{made: make(chan net.Conn), end: make(chan struct{})}
	server := &http.Server{Handler: handler} //nolint:gosec // nobody slow asks it
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		_ = server.Serve(line)
	}()
	t.Cleanup(func() {
		_ = server.Close()
		<-ended
	})
	guard := egress.NewGuard(nil, nil)
	guard.Dial = line.dial
	return guard
}

// pipes is a listener whose connections are in memory.
type pipes struct {
	made chan net.Conn
	end  chan struct{}
	once sync.Once
}

func (p *pipes) dial(ctx context.Context, _, _ string) (net.Conn, error) {
	ours, theirs := net.Pipe()
	select {
	case p.made <- theirs:
		return ours, nil
	case <-p.end:
		return nil, net.ErrClosed
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (p *pipes) Accept() (net.Conn, error) {
	select {
	case conn := <-p.made:
		return conn, nil
	case <-p.end:
		return nil, net.ErrClosed
	}
}

func (p *pipes) Close() error {
	p.once.Do(func() { close(p.end) })
	return nil
}

func (p *pipes) Addr() net.Addr { return &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1)} }
