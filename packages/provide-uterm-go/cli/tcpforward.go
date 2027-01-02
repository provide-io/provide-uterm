//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"errors"
	"io"
	"net"
	"sync"
	"sync/atomic"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

const (
	// tcpLinger is how long the far end may be silent once the near one has said its last.
	tcpLinger = 5 * time.Second
	// tcpWriteTimeout is how long the near end may take over what it is sent.
	tcpWriteTimeout = 30 * time.Second
)

// tcpForward is a local TCP port on the TCP channel of a tunnel. The channel carries one
// stream and names no connection, so there is one at a time and others wait for their
// turn. What arrives while there is none is for one that has gone, and is not given to
// the next. Port of cli/_tcp_forward.TcpForward.
type tcpForward struct {
	send                 func(message []byte) error
	linger, writeTimeout time.Duration

	free sync.Mutex // held for a turn

	mu    sync.Mutex
	turn  *tcpTurn
	open  map[net.Conn]struct{}
	begin chan *tcpTurn
	done  chan struct{}
}

// tcpTurn is what the far end does to the connection whose turn it is.
type tcpTurn struct {
	conn  net.Conn
	ready chan struct{}
	over  chan struct{}
	once  sync.Once
	gone  atomic.Bool // the near end takes nothing more

	mu sync.Mutex
	// patience ends the turn when the far end is silent for too long; nil for as long as
	// the near end may still talk.
	patience *time.Timer
}

func newTCPForward(send func(message []byte) error) *tcpForward {
	return &tcpForward{
		send: send, linger: tcpLinger, writeTimeout: tcpWriteTimeout,
		open: map[net.Conn]struct{}{}, begin: make(chan *tcpTurn), done: make(chan struct{}),
	}
}

func (t *tcpTurn) end() { t.once.Do(func() { close(t.over) }) }

// bePatient gives the far end that long from now, if its silence matters.
func (t *tcpTurn) bePatient(limit time.Duration) {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.patience != nil {
		t.patience.Reset(limit)
	}
}

// run hands on what comes through the tunnel until nothing more does. The connections end
// with it.
func (f *tcpForward) run(arrived <-chan []byte) {
	defer f.end()
	// Register each turn in the same loop that receives frames. A sender on
	// arrived can resume before take runs, so serve must never install a new
	// recipient between a receive and the corresponding take.
	for {
		select {
		case message, ok := <-arrived:
			if !ok {
				return
			}
			f.take(message)
		case turn := <-f.begin:
			f.mu.Lock()
			f.turn = turn
			f.mu.Unlock()
			close(turn.ready)
		case <-f.done:
			return
		}
	}
}

func (f *tcpForward) end() {
	f.mu.Lock()
	defer f.mu.Unlock()
	select {
	case <-f.done:
		return
	default:
		close(f.done)
	}
	if f.turn != nil {
		f.turn.end()
	}
	for conn := range f.open {
		abort(conn)
	}
}

// abort closes conn without waiting for anything.
func abort(conn net.Conn) {
	if tcp, ok := conn.(*net.TCPConn); ok {
		_ = tcp.SetLinger(0)
	}
	_ = conn.Close()
}

func (f *tcpForward) take(message []byte) {
	f.mu.Lock()
	turn := f.turn
	f.mu.Unlock()
	frame, err := tunnelclient.DecodeFrame(message)
	if turn == nil || err != nil || frame.Channel != tunnelclient.ChannelTCP {
		return
	}
	select {
	case <-turn.over:
		return
	default:
	}
	if frame.IsEOF() {
		turn.end()
		return
	}
	// Its silence is not counted while the near end is busy with what it has said.
	turn.bePatient(f.writeTimeout + f.linger)
	_ = turn.conn.SetWriteDeadline(time.Now().Add(f.writeTimeout))
	if _, err := turn.conn.Write(frame.Payload); err != nil {
		turn.gone.Store(true)
		abort(turn.conn) // the reading of it finds that as well
	}
	turn.bePatient(f.linger)
}

// serve takes a connection, once those before it are done.
func (f *tcpForward) serve(conn net.Conn) {
	f.mu.Lock()
	f.open[conn] = struct{}{}
	f.mu.Unlock()
	f.free.Lock()
	turn := &tcpTurn{conn: conn, ready: make(chan struct{}), over: make(chan struct{})}
	select {
	case f.begin <- turn:
		<-turn.ready
		f.carry(turn)
	case <-f.done:
	}
	f.mu.Lock()
	f.turn = nil
	delete(f.open, conn)
	f.mu.Unlock()
	f.free.Unlock()
	_ = conn.Close() // what it was sent may still be on its way, which holds up nobody
}

// carry sends what the connection says, and then hears out the far end.
func (f *tcpForward) carry(turn *tcpTurn) {
	said := make(chan struct{})
	var sendErr error
	go func() {
		sendErr = f.say(turn)
		close(said)
	}()
	select {
	case <-turn.over:
		// One that the far end has ended says no more: the channel is the next one's.
		_ = turn.conn.SetReadDeadline(time.Now())
		<-said
		return
	case <-said:
		if sendErr != nil || f.send(tunnelclient.EncodeFrame(tunnelclient.ChannelTCP, nil, tunnelclient.FlagEOF)) != nil {
			return // the tunnel has ended
		}
		if turn.gone.Load() {
			return
		}
	}
	turn.mu.Lock()
	turn.patience = time.AfterFunc(f.linger, turn.end)
	turn.mu.Unlock()
	<-turn.over
	turn.patience.Stop()
}

// say sends what the connection says until that ends, and fails when the tunnel does.
func (f *tcpForward) say(turn *tcpTurn) error {
	buf := make([]byte, 4096)
	for {
		n, ended := turn.conn.Read(buf)
		if n > 0 {
			if err := f.send(tunnelclient.EncodeFrame(tunnelclient.ChannelTCP, buf[:n], tunnelclient.FlagData)); err != nil {
				return err
			}
		}
		if ended != nil {
			if !errors.Is(ended, io.EOF) {
				turn.gone.Store(true)
			}
			return nil
		}
	}
}
