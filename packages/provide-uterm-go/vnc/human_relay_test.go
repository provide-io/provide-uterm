//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

func corpus(t *testing.T, name string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/" + name + "_golden.json")
	if err == nil {
		err = json.Unmarshal(raw, into)
	}
	if err != nil {
		t.Fatal(err)
	}
}

// filtered is what the console gets, and how it ends. Numbers, for a []byte is base64 in JSON.
type filtered struct {
	Error *string
	Out   []int
	Ready int
}

func bytesOf(numbers []int) []byte {
	all := make([]byte, len(numbers))
	for i, number := range numbers {
		all[i] = byte(number)
	}
	return all
}

func (want filtered) check(t *testing.T, name string, sent []byte, policy PolicyEngine) {
	t.Helper()
	synctest.Test(t, func(t *testing.T) { // no time passes, so the relay asks once at most
		var out bytes.Buffer
		err := relayed(&out, policy, "operator").run(bytes.NewReader(sent))
		// It asks between any two messages after the viewer's first request.
		got := out.Bytes()
		asked := bytes.Count(got, whatChanged()) > bytes.Count(bytesOf(want.Out), whatChanged())
		if asked {
			got = bytes.Replace(got, whatChanged(), nil, 1)
		}
		if !bytes.Equal(got, bytesOf(want.Out)) || (err == io.EOF) != (want.Error == nil) || (asked && want.Ready == 0) {
			t.Errorf("%s: %d bytes, asked %v, %v, want %d, %d, %v", name, len(got), asked, err, len(want.Out), want.Ready, want.Error)
		}
	})
}

// TestRFBFilterCorpus replays rfbfilter_golden: what of a viewer's gets to the console.
func TestRFBFilterCorpus(t *testing.T) {
	var golden struct {
		Handshake []int
		Streams   []struct {
			Name             string
			Body             []int
			Allowed, Refused filtered
			NoChecker        filtered `json:"no_checker"`
		}
		MaxCutText         int      `json:"max_cut_text"`
		BadSecurityType    filtered `json:"bad_security_type"`
		UnknownMessage     filtered `json:"unknown_message"`
		ShortMessage       filtered `json:"short_message"`
		ShortHandshake     filtered `json:"short_handshake"`
		OversizedClipboard filtered `json:"oversized_clipboard"`
		OversizedThenMore  filtered `json:"oversized_then_more"`
		OversizedFullySent filtered `json:"oversized_fully_sent"`
		ClipboardAtTheCap  filtered `json:"clipboard_at_the_cap"`
	}
	corpus(t, "rfbfilter", &golden)
	hello := bytesOf(golden.Handshake)
	if golden.MaxCutText != maxCutText || len(golden.Streams) == 0 {
		t.Errorf("a clipboard of %d, %d streams", golden.MaxCutText, len(golden.Streams))
	}
	for _, row := range golden.Streams {
		sent := join(hello, bytesOf(row.Body))
		row.Allowed.check(t, row.Name, sent, allowPolicy{})
		row.Refused.check(t, row.Name+", refused", sent, denyPolicy{})
		row.NoChecker.check(t, row.Name+", nobody to ask", sent, nil)
	}
	paste := func(says, has int) []byte {
		head := binary.BigEndian.AppendUint32([]byte{clientCutText, 0, 0, 0}, uint32(says))
		return join(hello, head, make([]byte, has))
	}
	request := append([]byte{ClientFramebufferUpdateRequest}, make([]byte, 9)...)
	for name, row := range map[string]struct {
		want filtered
		sent []byte
	}{
		"bad_security_type":    {golden.BadSecurityType, []byte("RFB 003.008\n\x02\x01")},
		"unknown_message":      {golden.UnknownMessage, join(hello, []byte{99})},
		"short_message":        {golden.ShortMessage, join(hello, []byte{ClientKeyEvent, 0, 0, 0})},
		"short_handshake":      {golden.ShortHandshake, []byte("RFB 003.")},
		"oversized_clipboard":  {golden.OversizedClipboard, paste(maxCutText+1, 64)},
		"oversized_then_more":  {golden.OversizedThenMore, join(paste(maxCutText+1, 64), request)},
		"oversized_fully_sent": {golden.OversizedFullySent, join(paste(maxCutText+1, maxCutText+1), request)},
		"clipboard_at_the_cap": {golden.ClipboardAtTheCap, paste(maxCutText, maxCutText)},
	} {
		row.want.check(t, name, row.sent, allowPolicy{})
	}
}

// TestVNCRelayCorpus holds what the relay asks for, and how often, to vncrelay_golden.
func TestVNCRelayCorpus(t *testing.T) {
	var golden struct {
		Request   []int   `json:"drive_fbur"`
		Every     float64 `json:"default_update_drive_interval_s"`
		AskWithin float64 `json:"drive_handshake_wait_s"`
		Chunk     int     `json:"pump_chunk"`
	}
	corpus(t, "vncrelay", &golden)
	if !bytes.Equal(whatChanged(), bytesOf(golden.Request)) || updateEvery.Seconds() != golden.Every ||
		askWithin.Seconds() != golden.AskWithin || pictureChunk != golden.Chunk {
		t.Errorf("%+v", golden)
	}
}

// A console sends one picture for each request, and many a viewer asks once.
func TestARelayGoesOnAskingForPictures(t *testing.T) {
	request := append([]byte{ClientFramebufferUpdateRequest}, make([]byte, 9)...)
	for name, row := range map[string]struct {
		after time.Duration // that the viewer asks
		again int           // that the relay does, within a second
	}{
		"at once":  {0, 26},
		"late":     {askWithin - time.Millisecond, 26},
		"too late": {askWithin + time.Millisecond, 0},
	} {
		synctest.Test(t, func(t *testing.T) {
			var out bytes.Buffer
			viewer, sends := io.Pipe()
			done := make(chan error)
			go func() { done <- relayed(&out, denyPolicy{}, "op").run(viewer) }()
			_, _ = sends.Write(rfbHandshake())
			time.Sleep(row.after)
			_, _ = sends.Write(request)
			time.Sleep(time.Second + time.Millisecond)
			_ = sends.Close()
			if err := <-done; err != io.EOF {
				t.Errorf("%s: %v", name, err)
			}
			if want := join(rfbHandshake(), request, bytes.Repeat(whatChanged(), row.again)); !bytes.Equal(out.Bytes(), want) {
				t.Errorf("%s: %d bytes, want %d", name, out.Len(), len(want))
			}
		})
	}
}

// memoryConsole shows what it has been given and takes what it is sent.
type memoryConsole struct {
	shows  io.Reader
	heard  bytes.Buffer
	closed chan struct{}
}

func (c *memoryConsole) Read(p []byte) (int, error) {
	n, err := c.shows.Read(p)
	if err == io.EOF {
		<-c.closed
	}
	return n, err
}

func (c *memoryConsole) Write(p []byte) (int, error) { return c.heard.Write(p) }

func (c *memoryConsole) CloseWrite() error { close(c.closed); return nil }

func (*memoryConsole) Close() error { return errors.New("closed already") }

// How a viewer's messages are cut says nothing, and one may be longer than what is
// taken of a clipboard: the picture stays.
func TestAViewerMayCutItsMessagesAsItLikes(t *testing.T) {
	console := &memoryConsole{shows: bytes.NewReader(make([]byte, pictureChunk+1)), closed: make(chan struct{})}
	done := make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		defer close(done)
		viewer, err := websocket.Accept(w, r, nil)
		if err == nil {
			ServeHumanRelay(r.Context(), viewer, nil, &withdrawal.Visit{}, console, allowPolicy{}, "s", "l", "p", "op")
		}
	}))
	defer server.Close()
	viewer, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(server.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	viewer.SetReadLimit(-1)
	for _, want := range []int{pictureChunk, 1} {
		if _, picture, err := viewer.Read(t.Context()); err != nil || len(picture) != want {
			t.Errorf("%d bytes, %v, want %d", len(picture), err, want)
		}
	}
	long := binary.BigEndian.AppendUint32([]byte{clientCutText, 0, 0, 0}, 3*maxCutText)
	hello := rfbHandshake()
	for _, part := range [][]byte{hello[:5], {}, hello[5:], join(long, make([]byte, 3*maxCutText), key(1, 'a')[:3]), key(1, 'a')[3:]} {
		if err := viewer.Write(t.Context(), websocket.MessageBinary, part); err != nil {
			t.Fatal(err)
		}
	}
	_ = viewer.Close(websocket.StatusNormalClosure, "")
	<-done
	if want := join(hello, key(1, 'a'), key(0, 'a')); !bytes.Equal(console.heard.Bytes(), want) {
		t.Errorf("%v, want %v", console.heard.Bytes(), want)
	}
}
