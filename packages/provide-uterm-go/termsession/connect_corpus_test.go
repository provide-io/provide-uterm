//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package termsession

import (
	"net/http"
	"reflect"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// same holds got to want.
func same(t *testing.T, what string, got, want any) {
	t.Helper()
	if !reflect.DeepEqual(got, want) {
		t.Errorf("%s: %+v, want %+v", what, got, want)
	}
}

// checkSession holds a session to how it is read, and what is sent of "hé".
func checkSession(t *testing.T, what string, s *TransportSession, reads emulator.Encoding, frames bool, sent []string) {
	t.Helper()
	wire := &fakeTransport{}
	s.transport = wire
	if err := s.Send(t.Context(), "h\u00e9\r"); err != nil {
		t.Fatal(err)
	}
	got := []string{}
	for _, data := range wire.sent {
		got = append(got, controlchannel.WSBytesToChannelStr(data))
	}
	same(t, what, got, sent)
	same(t, what, s.receiveEncoding, reads)
	same(t, what, s.Decoder()([]byte{0x82}), reads.Decode([]byte{0x82}))
	same(t, what, s.controlDecoder != nil, frames)
}

// TestConnectSessionCorpus replays connectsession_golden: what a transport is told of
// what the caller of ConnectTelnet and ConnectWS said, and what is sent.
func TestConnectSessionCorpus(t *testing.T) {
	type told struct {
		Cols, Rows        int
		Term, Origin, URL string
		Timeout           float64
		PingInterval      float64           `json:"ping_interval"`
		PingTimeout       float64           `json:"ping_timeout"`
		CloseTimeout      float64           `json:"close_timeout"`
		ConnectTimeout    float64           `json:"connect_timeout"`
		AdditionalHeaders map[string]string `json:"additional_headers"`
		ReceiveEncoding   string            `json:"receive_encoding"`
		TextFrameEncoding string            `json:"text_frame_encoding"`
		ControlFrames     bool              `json:"control_frames"`
	}
	type row struct {
		Name          string
		Kwargs        told
		Construction  struct{ Kwargs told }
		ConnectedWith struct{ Kwargs told } `json:"connected_with"`
		Sent          []string
		URL           string
	}
	var corpus struct{ Telnet, Websocket []row }
	sharedcorpus.Read(t, "connectsession", &corpus)
	if len(corpus.Telnet) == 0 || len(corpus.Websocket) == 0 {
		t.Fatal("no rows")
	}
	seconds := func(number float64) time.Duration { return time.Duration(number * float64(time.Second)) }
	headers := func(given map[string]string) http.Header {
		if given == nil {
			return nil
		}
		made := http.Header{}
		for name, value := range given {
			made.Set(name, value)
		}
		return made
	}
	receives := map[string]emulator.Encoding{"": emulator.CP437, "latin-1": emulator.Latin1}
	for _, row := range corpus.Telnet {
		said, want := row.Kwargs, row.ConnectedWith.Kwargs
		opts := TelnetOptions{
			Cols: said.Cols, Rows: said.Rows, Term: said.Term, ConnectTimeout: seconds(said.ConnectTimeout),
			ReceiveEncoding: receives[said.ReceiveEncoding], ControlFrames: said.ControlFrames,
		}
		same(t, row.Name, opts.connection(), transports.ConnectOptions{
			Cols: want.Cols, Rows: want.Rows, Term: want.Term, Timeout: seconds(want.Timeout),
		})
		checkSession(t, row.Name, NewTelnetSession("bbs.example", 23, opts), opts.ReceiveEncoding, opts.ControlFrames, row.Sent)
	}
	for _, row := range corpus.Websocket {
		said, want := row.Kwargs, row.ConnectedWith.Kwargs
		opts := WSOptions{
			Cols: said.Cols, Rows: said.Rows, Origin: said.Origin, AdditionalHeaders: headers(said.AdditionalHeaders),
			PingInterval: seconds(said.PingInterval), PingTimeout: seconds(said.PingTimeout), CloseTimeout: seconds(said.CloseTimeout),
			TextFrames: transports.TextEncoding(said.TextFrameEncoding), ControlFrames: said.ControlFrames,
		}
		connection := opts.connection(row.URL)
		if connection.Cols != orElse(said.Cols, 80) || connection.Rows != orElse(said.Rows, 25) {
			t.Errorf("%s: %dx%d", row.Name, connection.Cols, connection.Rows)
		}
		same(t, row.Name, connection.WS, transports.WSOptions{
			URL: want.URL, Origin: want.Origin, Headers: headers(want.AdditionalHeaders),
			Asking:       wsalive.Asking{Every: seconds(want.PingInterval), Within: seconds(want.PingTimeout)},
			CloseTimeout: seconds(want.CloseTimeout),
			TextFrames:   transports.TextEncoding(row.Construction.Kwargs.TextFrameEncoding),
		})
		checkSession(t, row.Name, NewWSSession(row.URL, opts), opts.ReceiveEncoding, opts.ControlFrames, row.Sent)
	}
}
