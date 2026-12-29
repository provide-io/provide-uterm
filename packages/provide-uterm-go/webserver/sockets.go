//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"bufio"
	"net"
	"net/http"
	"sync"
	"time"

	"github.com/coder/websocket"
)

// Sockets are the WebSockets that a server has open. [http.Server.Shutdown] knows nothing
// of them, and what handles them uses what the server closes after itself.
type Sockets struct {
	mu    sync.Mutex
	open  map[*socket]struct{}
	ended bool
	// handled is done when nothing handles a socket any longer.
	handled sync.WaitGroup
}

// socket is one of them, and first the answer to the request for it.
type socket struct {
	http.ResponseWriter
	conn *websocket.Conn
	// line is what the socket goes over.
	line net.Conn
}

// Hijack implements [http.Hijacker].
func (s *socket) Hijack() (net.Conn, *bufio.ReadWriter, error) {
	line, buffered, err := http.NewResponseController(s.ResponseWriter).Hijack()
	s.line = line
	return line, buffered, err
}

// Accept is [websocket.Accept] for a socket that ends with the server. Whoever handles it
// calls handled when that is over, which closes it.
func (s *Sockets) Accept(w http.ResponseWriter, r *http.Request, options *websocket.AcceptOptions) (conn *websocket.Conn, handled func(), err error) {
	s.mu.Lock()
	if s.ended {
		s.mu.Unlock()
		http.Error(w, http.StatusText(http.StatusServiceUnavailable), http.StatusServiceUnavailable)
		return nil, nil, http.ErrServerClosed
	}
	s.handled.Add(1)
	s.mu.Unlock()
	one := &socket{ResponseWriter: w}
	one.conn, err = websocket.Accept(one, r, options)
	if err != nil {
		s.handled.Done()
		return nil, nil, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.open == nil {
		s.open = map[*socket]struct{}{}
	}
	s.open[one] = struct{}{}
	if s.ended {
		go one.goodbye()
	}
	return one.conn, sync.OnceFunc(func() {
		// Nobody has closed it when the other end has hung up without a goodbye. One that
		// is being said is waited for.
		_ = one.conn.CloseNow()
		s.mu.Lock()
		delete(s.open, one)
		s.mu.Unlock()
		s.handled.Done()
	}), nil
}

// goodbyeLimit is how long whoever is told goodbye may take to say it too.
const goodbyeLimit = time.Second

// goodbye tells whoever is there that the server ends, with the code that the reference
// has for it, and hangs up on somebody who does not answer.
func (s *socket) goodbye() {
	timer := time.AfterFunc(goodbyeLimit, func() { _ = s.line.Close() })
	defer timer.Stop()
	_ = s.conn.Close(websocket.StatusServiceRestart, "")
}

// End says goodbye to whoever is there, and waits for as long as limit until nothing
// handles a socket any longer. It reports whether that is so.
func (s *Sockets) End(limit time.Duration) bool {
	s.mu.Lock()
	s.ended = true
	for one := range s.open {
		go one.goodbye()
	}
	s.mu.Unlock()
	over := make(chan struct{})
	go func() {
		defer close(over)
		s.handled.Wait()
	}()
	select {
	case <-over:
		return true
	case <-time.After(limit):
		return false
	}
}
