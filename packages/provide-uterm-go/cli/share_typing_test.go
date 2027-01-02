//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// silentTerminal is a terminal that shows nothing, and keeps what is typed into it
// until that ends is what is wanted.
type silentTerminal struct {
	mu     sync.Mutex
	over   chan struct{}
	got    string
	wanted string
}

const lastWord = "the end"

func (s *silentTerminal) Read([]byte) (int, error) {
	select {
	case <-s.over:
	case <-time.After(patience):
	}
	return 0, io.EOF
}
func (*silentTerminal) HangUp() bool   { return true }
func (s *silentTerminal) Close() error { return nil }
func (s *silentTerminal) Write(typed []byte) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.got += string(typed)
	if s.got == s.wanted {
		close(s.over)
	}
	return len(typed), nil
}

// TestShareBridgesCorpus replays what share_golden § bridges receives: only the
// payload of a frame for the terminal is typed into it.
func TestShareBridgesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "share_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Bridges []struct {
			Name     string
			Receives []*string
			Log      [][]any
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Bridges) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Bridges), err)
	}
	for _, row := range corpus.Bridges {
		f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
			for _, message := range row.Receives {
				if message == nil || *message == "" { // the connection fails, or ends
					break
				}
				sent, err := hex.DecodeString(*message)
				if err != nil {
					t.Error(err)
				}
				_ = c.Write(ctx, websocket.MessageBinary, sent)
			}
			last := tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte(lastWord), tunnelclient.FlagData)
			_ = c.Write(ctx, websocket.MessageBinary, last)
			_, _, _ = c.Read(ctx)
		})
		client := tunnelclient.NewClient("ws"+strings.TrimPrefix(f.srv.URL, "http")+"/tunnel", "")
		ctx, cancel := context.WithTimeout(t.Context(), patience)
		if err := client.Connect(ctx); err != nil {
			t.Fatal(err)
		}
		want := ""
		for _, step := range row.Log {
			if strings.HasPrefix(step[0].(string), "write") {
				want += step[1].(string)
			}
		}
		terminal := &silentTerminal{over: make(chan struct{}), wanted: want + lastWord}
		if err := bridgeShare(ctx, client, terminal); err != nil {
			t.Errorf("%s: it ends with %v", row.Name, err)
		}
		cancel()
		_ = client.Close()
		terminal.mu.Lock()
		defer terminal.mu.Unlock()
		if terminal.got != terminal.wanted {
			t.Errorf("%s: typed %q, want %q", row.Name, terminal.got, terminal.wanted)
		}
	}
}

// What a viewer types at a real server reaches the program that a real uterm share
// runs, and nothing else does; what the program prints reaches the viewer.
func TestTypingReachesASharedProgram(t *testing.T) {
	typed := []string{"ls -la\r", "x", "\u00e9\u2603", "\x02\x00GET / HTTP/1.1\r\n", "\x01\x01"}
	shown := proof{ask: func(s *provenServer) any {
		file := filepath.Join(s.TempDir(), "token")
		if err := os.WriteFile(file, []byte(token(document{"roles": "admin"})), 0o600); err != nil {
			s.Fatal(err)
		}
		ctx, cancel := context.WithTimeout(s.Context(), 2*patience)
		defer cancel()
		ended := make(chan struct{})
		go func() {
			defer close(ended)
			_ = runShare(ctx, shareOptions{
				Server: s.url, TokenFile: file, Cmd: []string{"/bin/sh", "-c", "stty raw -echo; sleep 0.5; printf ready; exec cat"},
			}, io.Discard)
		}()
		var id string
		s.eventually(func() bool {
			var tunnels []document
			_ = json.Unmarshal([]byte(s.do(ask{path: "/api/tunnels"}).body), &tunnels)
			for _, one := range tunnels {
				id, _ = one["tunnel_id"].(string)
			}
			return id != "" && s.hub.HasWorkerSocket(id)
		})
		s.do(ask{path: "/api/sessions/" + id + "/mode", body: document{"input_mode": "open"}})
		viewer, _ := s.dial("/ws/browser/"+id+"/term", ask{}.headers())
		send := func(message document) {
			frame, _ := controlchannel.EncodeControlFrame(message)
			if err := viewer.Write(ctx, websocket.MessageText, []byte(frame)); err != nil {
				s.Fatal(err)
			}
		}
		decoder := controlchannel.NewDecoder(controlchannel.DecoderOptions{})
		var shown strings.Builder
		until := func(text string) {
			for !strings.Contains(shown.String(), text) {
				_, raw, err := viewer.Read(ctx)
				if err != nil {
					s.Fatalf("%v after %q", err, shown.String())
				}
				events, _ := decoder.Feed(string(raw))
				for _, event := range events {
					if data, is := event.(controlchannel.DataChunk); is {
						shown.WriteString(data.Data)
					}
				}
			}
		}
		until("ready")
		// For an agent that inspects HTTP; a terminal has nothing to toggle.
		send(document{"type": "http_intercept_toggle", "enabled": true})
		for _, text := range typed {
			send(document{"type": "input", "data": text})
		}
		until("\x01\x01")
		cancel()
		<-ended
		_, after, _ := strings.Cut(shown.String(), "ready")
		return after
	}}.answer(t, document{})
	if want := strings.Join(typed, ""); shown != want {
		t.Errorf("the program got %q, want %q", shown, want)
	}
}
