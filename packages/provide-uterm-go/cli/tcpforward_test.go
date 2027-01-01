//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"errors"
	"io"
	"net"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

var tcpEOF = tunnelclient.EncodeFrame(tunnelclient.ChannelTCP, nil, tunnelclient.FlagEOF)

func tcpData(data string) []byte {
	return tunnelclient.EncodeFrame(tunnelclient.ChannelTCP, []byte(data), tunnelclient.FlagData)
}

// farEnd is the other end of a tunnel, and a local port on it.
type farEnd struct {
	*testing.T
	*tcpForward
	sent  chan []byte
	inbox chan []byte // closed when the tunnel ends
	port  net.Listener
	ran   chan struct{} // closed once it has ended
}

func newFarEnd(t *testing.T, linger, writeTimeout time.Duration) *farEnd {
	t.Helper()
	port, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	far := &farEnd{T: t, sent: make(chan []byte, 1000), inbox: make(chan []byte), port: port, ran: make(chan struct{})}
	far.tcpForward = newTCPForward(func(message []byte) error { far.sent <- message; return nil })
	if far.linger != tcpLinger || far.writeTimeout != tcpWriteTimeout {
		t.Errorf("it waits for %v and %v", far.linger, far.writeTimeout)
	}
	far.linger, far.writeTimeout = linger, writeTimeout
	go func() {
		for {
			conn, err := port.Accept()
			if err != nil {
				return
			}
			go far.serve(conn)
		}
	}()
	go func() { far.run(far.inbox); close(far.ran) }()
	t.Cleanup(func() { _ = port.Close() })
	return far
}

func (f *farEnd) client(says string) *net.TCPConn {
	f.Helper()
	conn, err := net.Dial("tcp", f.port.Addr().String())
	if err != nil {
		f.Fatal(err)
	}
	f.Cleanup(func() { _ = conn.Close() })
	_ = conn.SetReadDeadline(time.Now().Add(patience))
	_, _ = conn.Write([]byte(says))
	return conn.(*net.TCPConn)
}

func (f *farEnd) heard(messages ...[]byte) {
	f.Helper()
	for _, want := range messages {
		select {
		case got := <-f.sent:
			if !bytes.Equal(got, want) {
				f.Fatalf("heard %q, want %q", got, want)
			}
		case <-time.After(patience):
			f.Fatalf("never heard %q", want)
		}
	}
}

func (f *farEnd) gets(conn net.Conn, want string) {
	f.Helper()
	if got, err := io.ReadAll(conn); string(got) != want || err != nil {
		f.Fatalf("it got %q (%v), want %q", got, err, want)
	}
}

func TestNobodyGetsWhatWasForAnEarlierConnection(t *testing.T) {
	far := newFarEnd(t, 50*time.Millisecond, patience)
	first := far.client("one")
	far.heard(tcpData("one"))
	_ = first.Close()
	// The far end says nothing for so long that this one's turn is over.
	far.heard(tcpEOF)
	time.Sleep(200 * time.Millisecond)
	far.inbox <- tcpData("late")
	second := far.client("two")
	far.heard(tcpData("two"))
	far.inbox <- tcpData("for the second")
	far.inbox <- tcpEOF
	far.gets(second, "for the second")
}

func TestConnectionsHaveTheirTurns(t *testing.T) {
	far := newFarEnd(t, patience, patience)
	first := far.client("one")
	far.heard(tcpData("one"))
	second := far.client("two")
	time.Sleep(50 * time.Millisecond)
	if len(far.sent) != 0 {
		t.Error("the second one is heard while the first is on")
	}
	far.inbox <- tcpData("for the first")
	far.inbox <- tcpEOF
	far.gets(first, "for the first")
	// The first has been ended by the far end: the channel is the second's now.
	far.heard(tcpData("two"))
	far.inbox <- tcpData("for the second")
	far.inbox <- tcpEOF
	far.gets(second, "for the second")
}

func TestTheFarEndAnswersAfterTheLastWord(t *testing.T) {
	far := newFarEnd(t, 300*time.Millisecond, patience)
	conn := far.client("question")
	_ = conn.CloseWrite()
	far.heard(tcpData("question"), tcpEOF)
	for range 5 { // it has as long as it goes on talking
		time.Sleep(100 * time.Millisecond)
		far.inbox <- tcpData(".")
	}
	far.gets(conn, ".....")
}

func TestAConnectionThatBreaksMakesRoom(t *testing.T) {
	far := newFarEnd(t, time.Hour, patience)
	first := far.client("one")
	far.heard(tcpData("one"))
	_ = first.SetLinger(0) // closed with a reset, as by a program that is killed
	_ = first.Close()
	far.heard(tcpEOF)
	far.client("two")
	far.heard(tcpData("two"))
}

func TestOneThatTakesNothingIsGivenUp(t *testing.T) {
	far := newFarEnd(t, time.Hour, 100*time.Millisecond)
	far.client("one")
	far.heard(tcpData("one"))
	// More than any buffer on the way holds, and nobody reads it.
	full := tcpData(strings.Repeat("x", 1<<20))
	for range 32 {
		far.inbox <- full
	}
	far.heard(tcpEOF)
	far.client("two")
	far.heard(tcpData("two"))
}

func TestOnlyTheChannelForTCPIsWritten(t *testing.T) {
	far := newFarEnd(t, patience, patience)
	conn := far.client("one")
	far.heard(tcpData("one"))
	for _, message := range [][]byte{
		tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte("typed"), tunnelclient.FlagData),
		{}, {2}, tcpData("data"), tcpEOF, tcpData("more"),
	} {
		far.inbox <- message
	}
	far.gets(conn, "data")
}

func TestAllEndWithTheTunnel(t *testing.T) {
	far := newFarEnd(t, patience, patience)
	first := far.client("one")
	far.heard(tcpData("one"))
	second := far.client("two")
	time.Sleep(50 * time.Millisecond)
	close(far.inbox)
	<-far.ran
	for _, conn := range []net.Conn{first, second, far.client("late")} {
		if got, _ := io.ReadAll(conn); len(got) != 0 {
			t.Errorf("it got %q", got)
		}
	}
}

// What nobody takes any more ends a turn.
func TestAForwardWhoseTunnelTakesNothing(t *testing.T) {
	for _, says := range []string{"a word", ""} {
		ours, theirs := net.Pipe()
		forward := newTCPForward(func([]byte) error { return errors.New("the tunnel is closed") })
		inbox := make(chan []byte)
		go forward.run(inbox)
		t.Cleanup(func() { close(inbox) })
		done := make(chan struct{})
		go func() { forward.serve(ours); close(done) }()
		_, _ = theirs.Write([]byte(says))
		_ = theirs.Close()
		select {
		case <-done:
		case <-time.After(patience):
			t.Errorf("after %q it goes on", says)
		}
	}
	ours, theirs := net.Pipe()
	abort(ours)
	if _, err := theirs.Read(make([]byte, 1)); err == nil {
		t.Error("it is open")
	}
}

// One that the far end has ended gets nothing more, also before the next has its turn.
func TestATurnThatIsOverGetsNothing(t *testing.T) {
	ours, theirs := net.Pipe()
	_ = theirs.Close() // a write would fail, and be the end of it
	forward := newTCPForward(func([]byte) error { return nil })
	forward.turn = &tcpTurn{conn: ours, over: make(chan struct{})}
	forward.take(tcpEOF)
	if forward.take(tcpData("more")); forward.turn.gone.Load() {
		t.Error("it was written to")
	}
}

func TestTCPForwardShutdownReleasesWaitingConnections(t *testing.T) {
	forward := newTCPForward(func([]byte) error {
		t.Error("sent a frame after shutdown")
		return nil
	})
	forward.end()
	ours, theirs := net.Pipe()
	defer func() { _ = theirs.Close() }()
	done := make(chan struct{})
	go func() {
		forward.serve(ours)
		forward.run(nil)
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(patience):
		t.Fatal("shutdown left a pending registration")
	}
}
