//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package termsession

import (
	"bytes"
	"context"
	"encoding/hex"
	"fmt"
	"io"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

type finiteReads struct {
	fakeTransport
	reads [][]byte
}

func (f *finiteReads) Receive(context.Context, int, time.Duration) ([]byte, error) {
	if len(f.reads) == 0 {
		return nil, io.EOF
	}
	data := f.reads[0]
	f.reads = f.reads[1:]
	return data, nil
}

// Install both taps before starting the reader. The reader closes Done after
// consuming EOF and flushing any partial character on the screen and text tap.
func checkReads(t *testing.T, reads [][]byte, options Options, want string, raw []byte, controls []string) {
	t.Helper()
	transport := &finiteReads{reads: reads}
	s := New(transport, func(context.Context) error { return nil }, options)
	var wire, text bytes.Buffer
	var frames []string
	s.AddWatch(func(_ map[string]any, b []byte) { wire.Write(b) })
	s.AddTextWatch(func(_ map[string]any, b []byte) { text.Write(b) })
	s.AddControlFrameWatch(func(message map[string]any) { frames = append(frames, fmt.Sprint(message["name"])) })
	if err := s.Connect(t.Context()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = s.Close(context.Background()) }()
	select {
	case <-s.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("reader did not reach EOF")
	}
	same(t, "screen", strings.TrimSpace(s.Snapshot().Screen), want)
	same(t, "text", text.String(), want)
	same(t, "raw", wire.Bytes(), raw)
	same(t, "control", frames, controls)
}

func TestSessionReads(t *testing.T) {
	var rows []struct {
		Name, Encoding, Text string
		Reads                []string
	}
	sharedcorpus.Read(t, "sessionreads", &rows)
	if len(rows) < 5 {
		t.Fatal("missing session read cases")
	}
	for _, row := range rows {
		for _, framed := range []bool{false, true} {
			t.Run(fmt.Sprintf("%s/framed=%t", row.Name, framed), func(t *testing.T) {
				var reads [][]byte
				for _, chunk := range row.Reads {
					data, err := hex.DecodeString(chunk)
					if err != nil {
						t.Fatal(err)
					}
					reads = append(reads, data)
				}
				encoding, ok := map[string]emulator.Encoding{"utf-8": emulator.UTF8, "cp437": emulator.CP437}[row.Encoding]
				if !ok {
					t.Fatal(row.Encoding)
				}
				checkReads(t, reads, Options{ReceiveEncoding: encoding, ControlFrames: framed}, row.Text, bytes.Join(reads, nil), nil)
			})
		}
	}
}

func TestSessionReadsFramedUnicode(t *testing.T) {
	frame := controlFrameBytes(t, map[string]any{"type": "hello", "name": "中"})
	var reads [][]byte
	for _, b := range []byte("é" + string(frame) + "中") {
		reads = append(reads, []byte{b})
	}
	checkReads(t, reads, Options{ReceiveEncoding: emulator.UTF8, ControlFrames: true}, "é中", []byte("é中"), []string{"中"})
}

func TestTextWatchResizeBetweenCharacterBytes(t *testing.T) {
	s := New(&fakeTransport{}, func(context.Context) error { return nil }, Options{
		Cols: 80, Rows: 24, ReceiveEncoding: emulator.UTF8,
	})
	var events []string
	s.AddTextWatch(func(state map[string]any, data []byte) {
		if data == nil {
			events = append(events, fmt.Sprint(state["resized"], state["cols"], state["rows"]))
		} else {
			events = append(events, string(data))
		}
	})
	data := []byte("中")
	s.take(data[:1])
	s.Resize(100, 40, data[:1])
	s.take(data[1:])
	s.finishOutput()
	same(t, "events", events, []string{"true 100 40", "中"})
	same(t, "screen", strings.TrimSpace(s.Snapshot().Screen), "中")
}
