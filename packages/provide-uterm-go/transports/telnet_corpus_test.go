//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// octets are bytes that a corpus writes as numbers.
type octets []int

func (o octets) bytes() []byte {
	out := make([]byte, len(o))
	for i, value := range o {
		out[i] = byte(value)
	}
	return out
}

func sameOctets(t *testing.T, what string, got []byte, want octets) {
	t.Helper()
	if !bytes.Equal(got, want.bytes()) {
		t.Errorf("%s: %v, want %v", what, got, want)
	}
}

// parsedEvent is an event as telnetparse_golden writes it.
type parsedEvent struct {
	Body  octets
	Cmd   byte
	IsSub bool `json:"is_sub"`
	Opt   byte
}

func asParsed(events []telnetEvent) []parsedEvent {
	out := make([]parsedEvent, 0, len(events))
	for _, event := range events {
		row := parsedEvent{Body: octets{}, Cmd: event.cmd, Opt: event.opt}
		if event.kind == evSubneg {
			row.Cmd, row.IsSub = cmdSB, true
			for i, value := range event.payload {
				if i == 0 {
					row.Opt = value
				} else {
					row.Body = append(row.Body, int(value))
				}
			}
		}
		out = append(out, row)
	}
	return out
}

// TestTelnetParseCorpus replays telnetparse_golden.
func TestTelnetParseCorpus(t *testing.T) {
	type outcome struct {
		Events            []parsedEvent
		Payload, Leftover octets
	}
	var corpus struct {
		Escapes []struct {
			Name          string
			Input, Output octets
		}
		Parses []struct {
			Name           string
			Input, Payload octets
			Final          bool
			Consumed       int
			Events         []parsedEvent
		}
		Stream octets
		Pieces map[int]outcome `json:"stream_in_pieces"`
	}
	sharedcorpus.Read(t, "telnetparse", &corpus)
	if len(corpus.Escapes) == 0 || len(corpus.Parses) == 0 || len(corpus.Pieces) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Escapes {
		sameOctets(t, row.Name, escapeIAC(row.Input.bytes()), row.Output)
		sameOctets(t, row.Name+", for others", EscapeIAC(row.Input.bytes()), row.Output)
	}
	for _, row := range corpus.Parses {
		payload, events, consumed := parseTelnetBuffer(row.Input.bytes(), row.Final)
		sameOctets(t, row.Name, payload, row.Payload)
		sharedcorpus.Same(t, row.Name+", events", asParsed(events), row.Events)
		if consumed != row.Consumed {
			t.Errorf("%s: %d consumed, want %d", row.Name, consumed, row.Consumed)
		}
	}
	for size, want := range corpus.Pieces {
		var held, payload []byte
		var events []telnetEvent
		for piece := range slices.Chunk(corpus.Stream.bytes(), size) {
			held = append(held, piece...)
			text, seen, consumed := parseTelnetBuffer(held, false)
			payload, events, held = append(payload, text...), append(events, seen...), held[consumed:]
		}
		sameOctets(t, "the stream in pieces", payload, want.Payload)
		sameOctets(t, "what is left of it", held, want.Leftover)
		sharedcorpus.Same(t, "its events", asParsed(events), want.Events)
	}
}

// telnetPeer is a connected transport and the other end of it.
type telnetPeer struct {
	*TelnetTransport
	conn net.Conn
}

func newTelnetPeer(t *testing.T, cols, rows int, term string) *telnetPeer {
	t.Helper()
	taken := make(chan net.Conn, 1)
	host, port := startTCPServer(t, func(conn net.Conn) { taken <- conn })
	transport := NewTelnetTransport()
	if err := transport.Connect(context.Background(), host, port, ConnectOptions{Cols: cols, Rows: rows, Term: term}); err != nil {
		t.Fatal(err)
	}
	conn := <-taken
	t.Cleanup(func() {
		_ = transport.Disconnect(context.Background())
		_ = conn.Close()
	})
	return &telnetPeer{TelnetTransport: transport, conn: conn}
}

// told hands the transport a message and gives what it makes of it.
func (p *telnetPeer) told(t *testing.T, message octets) []byte {
	t.Helper()
	if _, err := p.conn.Write(message.bytes()); err != nil {
		t.Fatal(err)
	}
	payload, err := p.Receive(context.Background(), 4096, 5*time.Second)
	if err != nil {
		t.Fatal(err)
	}
	return payload
}

// said hangs up and gives all that the transport wrote.
func (p *telnetPeer) said(t *testing.T) []byte {
	t.Helper()
	if err := p.Disconnect(context.Background()); err != nil {
		t.Fatal(err)
	}
	written, err := io.ReadAll(p.conn)
	if err != nil {
		t.Fatal(err)
	}
	return written
}

// hangUpFirst ends the connection from the other side, which has read what was written to it.
// One that has not would reset the connection.
func (p *telnetPeer) hangUpFirst(t *testing.T, written int) {
	t.Helper()
	if _, err := io.ReadFull(p.conn, make([]byte, written)); err != nil {
		t.Fatal(err)
	}
	_ = p.conn.Close()
}

// TestTelnetTransportCorpus replays telnet_transport_golden over real connections. That the
// reference's errors begin with a capital letter is the one difference.
func TestTelnetTransportCorpus(t *testing.T) {
	ctx := context.Background()
	var corpus struct {
		Cols, Rows int
		Term       string
		Timeout    float64 `json:"default_connect_timeout_s"`
		MaxBuffer  int     `json:"max_rx_buffer"`
		Handshake  struct {
			Offer octets `json:"opening_offer"`
		}
		Answers []struct {
			Name                     string
			Incoming, Payload, Reply octets
		}
		Receives []struct {
			Name             string
			Chunks, Payloads []octets
		}
		Sends []struct {
			Name        string
			Input, Wire octets
		}
		SetSize struct {
			Cols, Rows int
			Wire       octets
		} `json:"set_size"`
		Sequences map[string]octets
		Failures  struct {
			Closed    string                         `json:"closed_with_nothing_buffered"`
			Connected bool                           `json:"closed_leaves_it_disconnected"`
			Partial   struct{ First, Second octets } `json:"partial_then_close"`
			Unbounded string                         `json:"unbounded_subnegotiation"`
		}
	}
	sharedcorpus.Read(t, "telnet_transport", &corpus)
	if len(corpus.Answers) == 0 || len(corpus.Receives) == 0 || len(corpus.Sends) == 0 || len(corpus.Sequences) != 3 {
		t.Fatal("no rows")
	}
	if corpus.Cols != DefaultCols || corpus.Rows != DefaultRows || corpus.Term != DefaultTerm ||
		corpus.MaxBuffer != maxRxBufBytes || corpus.Timeout != DefaultConnectTimeout.Seconds() {
		t.Error("the defaults differ")
	}
	open := func() *telnetPeer { return newTelnetPeer(t, corpus.Cols, corpus.Rows, corpus.Term) }
	wire := func(what string, peer *telnetPeer, want ...octets) {
		t.Helper()
		sameOctets(t, what, peer.said(t), slices.Concat(append([]octets{corpus.Handshake.Offer}, want...)...))
	}
	peer := open()
	if !peer.IsConnected() || peer.PeerIP() != "127.0.0.1" {
		t.Errorf("connected %t to %q", peer.IsConnected(), peer.PeerIP())
	}
	wire("the opening", peer)
	for _, row := range corpus.Answers {
		peer = open()
		sameOctets(t, row.Name, peer.told(t, row.Incoming), row.Payload)
		wire(row.Name+", answered", peer, row.Reply)
	}
	for _, row := range corpus.Receives {
		peer = open()
		for i, chunk := range row.Chunks {
			sameOctets(t, row.Name, peer.told(t, chunk), row.Payloads[i])
		}
	}
	for _, row := range corpus.Sends {
		peer = open()
		if err := peer.Send(ctx, row.Input.bytes()); err != nil {
			t.Fatal(err)
		}
		wire(row.Name+", sent", peer, row.Wire)
	}

	resize := func(peer *telnetPeer, cols, rows int) {
		t.Helper()
		if err := peer.SetSize(ctx, cols, rows); err != nil {
			t.Fatal(err)
		}
	}
	peer = open()
	resize(peer, corpus.SetSize.Cols, corpus.SetSize.Rows)
	peer.told(t, octets{int(iacByte), int(cmdDO), int(optNAWS)})
	wire("another size, and asked for it", peer, corpus.SetSize.Wire, corpus.Sequences["naws_after_resize"])
	peer = open()
	resize(peer, 255, 25)
	wire("a size with a command byte", peer, corpus.Sequences["naws_with_a_command_byte"])
	peer = open()
	peer.told(t, octets{int(iacByte), int(cmdWILL), int(optNAWS)})
	peer.told(t, octets{int(iacByte), int(cmdDO), int(optNAWS)})
	wire("an option that the other end has", peer,
		octets{int(iacByte), int(cmdDONT), int(optNAWS)}, corpus.Sequences["incoming_will_suppresses_our_will"])

	fresh := NewTelnetTransport()
	_, received := fresh.Receive(ctx, 1, time.Millisecond)
	for what, err := range map[string]error{"send": fresh.Send(ctx, []byte("x")), "receive": received, "size": fresh.SetSize(ctx, 100, 40)} {
		if !errors.Is(err, ErrNotConnected) {
			t.Errorf("%s before a connection: %v", what, err)
		}
	}
	peer = open()
	peer.hangUpFirst(t, len(corpus.Handshake.Offer))
	if _, err := peer.Receive(ctx, 4096, 5*time.Second); err == nil || !strings.EqualFold(err.Error(), corpus.Failures.Closed) {
		t.Errorf("closed: %v", err)
	}
	if peer.IsConnected() != corpus.Failures.Connected {
		t.Error("connected still")
	}
	peer = open()
	sameOctets(t, "half a command", peer.told(t, octets{'a', int(iacByte)}), corpus.Failures.Partial.First)
	peer.hangUpFirst(t, len(corpus.Handshake.Offer))
	last, err := peer.Receive(ctx, 4096, 5*time.Second)
	if err != nil {
		t.Fatal(err)
	}
	sameOctets(t, "half a command at the end", last, corpus.Failures.Partial.Second)
	peer = open()
	go func() {
		_, _ = peer.conn.Write(append([]byte{iacByte, cmdSB, optTTYPE}, make([]byte, 2*maxRxBufBytes)...))
	}()
	for err = nil; err == nil; {
		_, err = peer.Receive(ctx, 1<<16, 5*time.Second)
	}
	if err.Error() != corpus.Failures.Unbounded {
		t.Errorf("a block without an end: %v", err)
	}
}
