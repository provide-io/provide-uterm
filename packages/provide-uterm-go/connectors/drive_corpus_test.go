//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// driven is a row of § drive_cases. Bytes are written one character each. The reference
// overlays a header on its screen, and this port shows a terminal's, so the screens are not
// compared; what is handed out, what is sent and the analysis are.
type driven struct {
	Name      string
	Config    map[string]any
	Chunks    []json.RawMessage
	Frames    []heard
	Sent      []string
	Messages  []struct{ Type, Data string }
	Analysis  string
	Connected bool
}

type heard struct {
	Binary, Closed bool
	Data           string
}

// output is what the row's messages print.
func (d driven) output() string {
	var said strings.Builder
	for _, message := range d.Messages {
		if message.Type == "term" {
			said.WriteString(message.Data)
		}
	}
	return said.String()
}

// act takes the step that the row is named after.
func act(t *testing.T, c *transportConnector, name string) {
	t.Helper()
	steps := map[string]func() error{
		"control taken and held":          func() error { return c.HandleControl("pause") },
		"a step requested":                func() error { return c.HandleControl("step") },
		"a control action nobody defined": func() error { return c.HandleControl("rewind") },
		"control taken and released":      func() error { return errors.Join(c.HandleControl("pause"), c.HandleControl("resume")) },
		"the mode changed to hijack":      func() error { return c.SetMode("hijack") },
		"the mode changed back":           func() error { return errors.Join(c.SetMode("hijack"), c.SetMode("open")) },
		"the screen cleared":              c.Clear,
	}
	typed := map[string]string{
		"CP437 input":                       "é界🙂",
		"input sent upstream":               map[bool]string{true: "ls -la\r\n", false: "list\r\n"}[c.kind == "ssh"],
		"input outside ASCII sent upstream": map[bool]string{true: "echo naïve\r\n", false: "naïve\r\n"}[c.kind == "ssh"],
		"input the endpoint cannot spell":   "naïve\r\n",
	}
	var err error
	if step := steps[name]; step != nil {
		err = step()
	} else if data := typed[name]; data != "" {
		err = c.HandleInput(t.Context(), data)
	}
	if err != nil {
		t.Errorf("%s, %s: %v", c.kind, name, err)
	}
	if name == "the screen cleared" && strings.TrimSpace(c.Snapshot().Screen) != "" {
		t.Errorf("%s: the screen is not cleared", c.kind)
	}
}

// listen collects what c hands out from its start on, as text.
func listen(c *transportConnector) func() string {
	var mu sync.Mutex
	var said strings.Builder
	build := c.build
	c.build = func() *termsession.TransportSession {
		session := build()
		session.AddTextWatch(func(_ map[string]any, raw []byte) {
			mu.Lock()
			defer mu.Unlock()
			said.Write(raw)
		})
		return session
	}
	return func() string {
		mu.Lock()
		defer mu.Unlock()
		return said.String()
	}
}

func (d driven) check(t *testing.T, c *transportConnector, said func() string) {
	t.Helper()
	// listen registers the text watcher before Start registers the byte counter.
	// Seeing the last character alone does not mean the counter has caught up.
	output, count := d.output(), received(d.Analysis)
	eventually(t, d.Name, func() bool {
		return said() == output && c.IsConnected() == d.Connected && received(c.Analysis()) == count
	})
	act(t, c, d.Name)
	if got := c.Analysis(); got != d.Analysis {
		t.Errorf("%s, %s: %q, want %q", c.kind, d.Name, got, d.Analysis)
	}
}

// endingTransport is a fakeTransport whose peer hangs up after what it said, as reading
// nothing means of SSH. Of telnet it means that nothing has come yet.
type endingTransport struct{ *fakeTransport }

func (e endingTransport) Receive(ctx context.Context, most int, timeout time.Duration) ([]byte, error) {
	data, err := e.fakeTransport.Receive(ctx, most, timeout)
	if err == nil && data != nil && len(data) == 0 {
		return nil, transports.ErrConnectionClosed
	}
	return data, err
}

// TestTelnetAndSSHSessionsCorpus replays § drive_cases of telnetconnector and
// sshconnector.
func TestTelnetAndSSHSessionsCorpus(t *testing.T) {
	for _, kind := range []string{"telnet", "ssh"} {
		var corpus struct {
			Drives []driven `json:"drive_cases"`
		}
		sharedcorpus.Read(t, kind+"connector", &corpus)
		if len(corpus.Drives) < 20 {
			t.Fatalf("%s: %d rows", kind, len(corpus.Drives))
		}
		for _, row := range corpus.Drives {
			opts := termsession.Options{SendEncoding: termsession.EncodingCP437}
			if kind == "ssh" {
				var err error
				opts, err = sshEncoding(row.Config)
				if err != nil {
					t.Fatal(err)
				}
				row.Config["insecure_no_host_check"] = true
			}
			built, err := Build("sess-1", "Demo Session", kind, row.Config)
			if err != nil {
				t.Fatal(err)
			}
			c := built.(*transportConnector)
			wire := newFakeTransport()
			c.build = func() *termsession.TransportSession {
				var transport transports.ConnectionTransport = wire
				if kind == "ssh" {
					transport = endingTransport{wire}
				}
				return termsession.New(transport, func(context.Context) error { return nil },
					opts)
			}
			said := listen(c)
			if err := c.Start(t.Context()); err != nil {
				t.Fatal(err)
			}
			for _, chunk := range row.Chunks {
				var text string
				var one heard
				if json.Unmarshal(chunk, &text) != nil {
					if err := json.Unmarshal(chunk, &one); err != nil {
						t.Fatal(err)
					}
					if !one.Binary && kind == "ssh" {
						wire.inbound <- []byte(one.Data)
						continue
					}
					text = one.Data
				}
				wire.inbound <- controlchannel.ChannelStrToBytes(text)
			}
			row.check(t, c, said)
			if row.Name == "incomplete UTF-8 at EOF" && !strings.Contains(c.Snapshot().Screen, "�") {
				t.Error("incomplete character missing from screen")
			}
			sent := []string{}
			for _, data := range wire.sent {
				sent = append(sent, controlchannel.WSBytesToChannelStr(data))
			}
			if !slices.Equal(sent, row.Sent) {
				t.Errorf("%s, %s: sent %q, want %q", kind, row.Name, sent, row.Sent)
			}
			_ = c.Stop(t.Context())
		}
	}
}

// TestWebSocketSessionsCorpus replays § drive_cases of wsconnector over a connection.
func TestWebSocketSessionsCorpus(t *testing.T) {
	var corpus struct {
		URL    string
		Drives []driven `json:"drive_cases"`
	}
	sharedcorpus.Read(t, "wsconnector", &corpus)
	if len(corpus.Drives) < 20 {
		t.Fatalf("%d rows", len(corpus.Drives))
	}
	for _, row := range corpus.Drives {
		told := make(chan []string, 1)
		upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			peer, err := websocket.Accept(w, r, nil)
			if err != nil {
				return
			}
			for _, frame := range row.Frames {
				switch {
				case frame.Closed:
					_ = peer.Close(websocket.StatusNormalClosure, "")
				case frame.Binary:
					_ = peer.Write(r.Context(), websocket.MessageBinary, controlchannel.ChannelStrToBytes(frame.Data))
				default:
					_ = peer.Write(r.Context(), websocket.MessageText, []byte(frame.Data))
				}
			}
			sent := []string{}
			for {
				kind, data, err := peer.Read(r.Context())
				if err != nil {
					break
				}
				sent = append(sent, kind.String()+" "+string(data))
			}
			told <- sent
		}))
		row.Config["url"] = "ws" + strings.TrimPrefix(upstream.URL, "http")
		c, err := newWebSocket("sess-1", "Demo Session", row.Config)
		if err != nil {
			t.Fatal(err)
		}
		c.upstream = []string{"url: " + corpus.URL} // as the corpus has it
		said := listen(c)
		if err := c.Start(t.Context()); err != nil {
			t.Fatal(err)
		}
		row.check(t, c, said)
		if row.Name == "a text frame with characters outside ASCII" {
			eventually(t, "the screen", func() bool { return strings.HasPrefix(c.Snapshot().Screen, "héllo \u2603") })
		}
		_ = c.Stop(t.Context())
		want := []string{}
		for _, text := range row.Sent {
			want = append(want, "MessageText "+text)
		}
		if sent := <-told; !slices.Equal(sent, want) {
			t.Errorf("%s: sent %q, want %q", row.Name, sent, want)
		}
		upstream.Close()
	}
}
