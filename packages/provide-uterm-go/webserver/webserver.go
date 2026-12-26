//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package webserver ends an HTTP server the way every one of ours ends.
package webserver

import (
	"context"
	"net"
	"net/http"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
)

// ShutdownLimit is how long a server that ends waits for the requests that are open.
const ShutdownLimit = defaults.ShutdownLimitS * time.Second

// Server is an HTTP server that ends as ours do. [New] makes one.
type Server struct {
	*http.Server

	mu sync.Mutex
	// ahead are the connections that no request has come on. The server itself takes one
	// for busy for its first five seconds, and a browser opens some that it never uses.
	ahead  map[net.Conn]struct{}
	ending bool
}

// New is a Server of server, whose ConnState it takes.
func New(server *http.Server) *Server {
	s := &Server{Server: server, ahead: map[net.Conn]struct{}{}}
	server.ConnState = s.changed
	return s
}

func (s *Server) changed(conn net.Conn, state http.ConnState) {
	s.mu.Lock()
	defer s.mu.Unlock()
	switch {
	case state != http.StateNew:
		delete(s.ahead, conn)
	case s.ending:
		_ = conn.Close()
	default:
		s.ahead[conn] = struct{}{}
	}
}

// Shutdown lets the requests that are open finish for as long as limit, and then ends
// them. A request that never ends would keep the program alive otherwise.
func (s *Server) Shutdown(limit time.Duration) {
	s.mu.Lock()
	s.ending = true
	for conn := range s.ahead {
		_ = conn.Close()
	}
	s.mu.Unlock()
	ctx, cancel := context.WithTimeout(context.Background(), limit)
	defer cancel()
	if s.Server.Shutdown(ctx) != nil {
		_ = s.Close()
	}
}

// Serve serves on ln until ctx ends, and then ends server as [Server.Shutdown] does. It
// returns an error when the server stops by itself.
func Serve(ctx context.Context, server *http.Server, ln net.Listener) error {
	ours, stopped := New(server), make(chan error, 1)
	go func() { stopped <- ours.Serve(ln) }()
	select {
	case <-ctx.Done():
		ours.Shutdown(ShutdownLimit)
		return nil
	case err := <-stopped:
		// Never http.ErrServerClosed: only the other arm ends the server.
		return err
	}
}
