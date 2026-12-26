//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package client

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

type controlRow struct {
	Name   string
	Role   WSRole
	Chunks []string
	Frames []map[string]any
	Error  *string
}

// decodeAll is every frame of what is received in chunks.
func decodeAll(t *testing.T, role WSRole, chunks ...string) []map[string]any {
	t.Helper()
	decoder, all := NewLogicalFrameDecoder(role), []map[string]any{}
	for _, chunk := range chunks {
		some, err := decoder.Feed(chunk)
		if err != nil {
			t.Fatal(err)
		}
		all = append(all, some...)
	}
	rest, err := decoder.Finish()
	if err != nil {
		t.Fatal(err)
	}
	return append(all, rest...)
}

// TestControlWSCorpus replays controlws_golden: what is sent for a frame, and which frames
// come out of what is received. The keys of a control frame are in the sender's order
// there and in the alphabet's here, so that those are compared by what they say.
func TestControlWSCorpus(t *testing.T) {
	var corpus struct {
		Encoded []struct {
			Name    string
			Payload map[string]any
			Encoded string
		}
		Decoded []controlRow
		Roles   map[string]string
	}
	sharedcorpus.Read(t, "controlws", &corpus)
	for _, row := range corpus.Encoded {
		encoded, err := encodeLogicalFrame(row.Payload)
		if err != nil || len(encoded) != len(row.Encoded) {
			t.Errorf("%s: %q %v, want %q", row.Name, encoded, err, row.Encoded)
		}
		sharedcorpus.Same(t, row.Name, decodeAll(t, RoleBrowser, encoded), decodeAll(t, RoleBrowser, row.Encoded))
	}
	for _, row := range corpus.Decoded {
		sharedcorpus.Same(t, row.Name+", "+string(row.Role), decodeAll(t, row.Role, row.Chunks...), row.Frames)
	}
	sharedcorpus.Same(t, "roles", map[string]string{
		"browser_data_type": NewLogicalFrameDecoder(RoleBrowser).dataType(),
		"worker_data_type":  NewLogicalFrameDecoder(RoleWorker).dataType(),
	}, corpus.Roles)
}

// TestControlWSClientCorpus replays what controlws_golden has a client send and receive. A
// value that is neither a frame nor text does not compile here, bytes and the refusals of
// send_json among them: those rows are passed over.
func TestControlWSClientCorpus(t *testing.T) {
	var corpus struct {
		Sent []struct {
			Name    string
			Value   any
			IsBytes bool `json:"is_bytes"`
			Sent    []any
			Message string
		}
		Received []controlRow
	}
	sharedcorpus.Read(t, "controlws", &corpus)

	says, heard := make(chan []string, 1), make(chan string, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		defer func() { _ = conn.CloseNow() }()
		chunks := <-says
		for _, chunk := range chunks {
			_ = conn.Write(r.Context(), websocket.MessageText, []byte(chunk))
		}
		if len(chunks) == 0 {
			_ = conn.Write(r.Context(), websocket.MessageBinary, []byte("x"))
		}
		for {
			_, data, err := conn.Read(r.Context())
			if err != nil {
				return
			}
			heard <- string(data)
		}
	}))
	defer server.Close()
	dial := func(role WSRole, chunks []string) *ControlWSClient {
		t.Helper()
		says <- chunks
		conn, err := Dial(t.Context(), "ws"+strings.TrimPrefix(server.URL, "http"), &DialOptions{Role: role})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = conn.conn.CloseNow() })
		return conn
	}

	sender := dial(RoleBrowser, []string{""})
	for _, row := range corpus.Sent {
		var err error
		switch value := row.Value.(type) {
		case map[string]any:
			err = sender.SendJSON(t.Context(), value)
		case string:
			if row.IsBytes {
				continue
			}
			err = sender.Send(t.Context(), value)
		default:
			continue
		}
		switch {
		case (err == nil) != (len(row.Sent) == 1):
			t.Errorf("%s: %v", row.Name, err)
		case err == nil:
			if got := <-heard; got != row.Sent[0] {
				t.Errorf("%s: sent %q, want %q", row.Name, got, row.Sent[0])
			}
		default:
			// The methods have Go's names in it.
			want := strings.NewReplacer("send_frame", "SendFrame", "send_json", "SendJSON").Replace(row.Message)
			if err.Error() != want {
				t.Errorf("%s: %q, want %q", row.Name, err, want)
			}
		}
	}
	for _, row := range corpus.Received {
		conn := dial(row.Role, row.Chunks)
		if row.Error != nil {
			if frame, err := conn.RecvFrame(t.Context()); err == nil {
				t.Errorf("%s: %v", row.Name, frame)
			}
			continue
		}
		got := []map[string]any{}
		for range row.Frames {
			frame, err := conn.RecvFrame(t.Context())
			if err != nil {
				t.Fatalf("%s: %v", row.Name, err)
			}
			got = append(got, frame)
		}
		sharedcorpus.Same(t, row.Name, got, row.Frames)
	}
}
