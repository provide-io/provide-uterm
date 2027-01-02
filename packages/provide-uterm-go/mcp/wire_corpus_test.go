//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"sync"
	"testing"

	mcpclient "github.com/mark3labs/mcp-go/v2/client"
	mcpgo "github.com/mark3labs/mcp-go/v2/mcp"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestWhereASessionMayGoCorpus replays mcpwire § hosts and urls: what of an address the
// tools take for an internal one.
func TestWhereASessionMayGoCorpus(t *testing.T) {
	var corpus struct {
		Hosts []struct {
			Host     string
			Internal bool
		}
		URLs []struct {
			URL       string
			Rejection map[string]any
		}
	}
	sharedcorpus.Read(t, "mcpwire", &corpus)
	if len(corpus.Hosts) < 200 || len(corpus.URLs) < 20 {
		t.Fatalf("%d hosts, %d urls", len(corpus.Hosts), len(corpus.URLs))
	}
	for _, row := range corpus.Hosts {
		if got := isInternalHost(row.Host); got != row.Internal {
			t.Errorf("%s: internal %t", row.Host, got)
		}
	}
	for _, row := range corpus.URLs {
		sharedcorpus.Same(t, row.URL, validateSessionCreateConfig("websocket", &row.URL, nil, nil), row.Rejection)
	}
}

// wireCall is one call of a tool, as a peer of both ends sees it.
type wireCall struct {
	Name, Tool string
	Args       map[string]any
	OK         bool
	Data       any
	Result     map[string]any
	Error      string
	Issues     []struct{ Loc, Type, Msg string }
	Requests   []map[string]any
}

// says is the text of a refusal, without a value, which may be a password.
func (c wireCall) says() string {
	text := c.Error
	for _, issue := range c.Issues {
		text += fmt.Sprintf("\n%s\n  %s [type=%s]", issue.Loc, issue.Msg, issue.Type)
	}
	return text
}

// recorder is a server that records what it is asked, and answers to script.
type recorder struct {
	mu     sync.Mutex
	status int
	data   any
	asked  []map[string]any
}

func (r *recorder) ServeHTTP(w http.ResponseWriter, request *http.Request) {
	r.mu.Lock()
	defer r.mu.Unlock()
	var body any
	if content, _ := io.ReadAll(request.Body); len(content) > 0 {
		_ = json.Unmarshal(content, &body)
	}
	r.asked = append(r.asked, map[string]any{"method": request.Method, "path": request.URL.Path, "query": request.URL.Query(), "body": body})
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(r.status)
	_ = json.NewEncoder(w).Encode(r.data)
}

// expect is what comes next.
func (r *recorder) expect(c wireCall) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.asked, r.data, r.status = []map[string]any{}, c.Data, http.StatusServiceUnavailable
	if data, _ := c.Data.(map[string]any); c.OK {
		r.status = http.StatusOK
	} else if data["ok"] == false {
		r.status = http.StatusAccepted // taken, but not typed
	}
}

// TestWireCorpus replays the rest of mcpwire over a connection to each side: the tools as
// they are listed, what a call asks of the server, and what comes back for it.
func TestWireCorpus(t *testing.T) {
	var corpus struct {
		Tools            []map[string]json.RawMessage
		Calls, Arguments []wireCall
	}
	sharedcorpus.Read(t, "mcpwire", &corpus)
	if len(corpus.Tools) != len(AllToolNames) || len(corpus.Calls) < 100 || len(corpus.Arguments) < 40 {
		t.Fatalf("%d tools, %d calls, %d arguments", len(corpus.Tools), len(corpus.Calls), len(corpus.Arguments))
	}
	backend := &recorder{}
	web := httptest.NewServer(backend)
	defer web.Close()
	tools, err := New(Config{BaseURL: web.URL, DefaultRole: "admin"})
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range corpus.Tools {
		var name string
		_ = json.Unmarshal(want["name"], &name)
		listed := tools.GetTool(name)
		if listed == nil {
			t.Errorf("%s is not listed", name)
			continue
		}
		got := plain(t, listed.Tool).(map[string]any)
		delete(got, "annotations") // empty; the library always writes them
		sharedcorpus.Same(t, name, got, want)
		// A model sees the order of the arguments, too.
		var schema bytes.Buffer
		err := json.Compact(&schema, want["inputSchema"])
		if ordered := strings.ReplaceAll(schema.String(), ".0,", ","); err != nil || ordered != string(listed.Tool.RawInputSchema) {
			t.Errorf("%s takes\n  %s, want\n  %s", name, listed.Tool.RawInputSchema, ordered)
		}
	}
	peer, err := mcpclient.NewInProcessClient(tools)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = peer.Close() }()
	if err := peer.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	if _, err := peer.Initialize(t.Context(), mcpgo.InitializeRequest{}); err != nil {
		t.Fatal(err)
	}
	for _, c := range append(corpus.Calls, corpus.Arguments...) {
		backend.expect(c)
		var call mcpgo.CallToolRequest
		call.Params.Name, call.Params.Arguments = c.Tool, c.Args
		result, err := peer.CallTool(t.Context(), call)
		if strings.HasPrefix(c.Error, "Unknown tool") {
			// The library refuses it as the protocol has it, before anything of ours is asked.
			if err == nil {
				t.Errorf("%s: %+v", c.Name, result)
			}
			continue
		}
		if err != nil {
			t.Errorf("%s: %v", c.Name, err)
			continue
		}
		for _, request := range c.Requests {
			query := url.Values{}
			for _, pair := range request["query"].([]any) {
				query.Add(pair.([]any)[0].(string), pair.([]any)[1].(string))
			}
			request["query"] = query
		}
		sharedcorpus.Same(t, c.Name+": asked", backend.asked, c.Requests)
		said := result.Content[0].(mcpgo.TextContent).Text
		if c.Error != "" {
			if !result.IsError || said != c.says() {
				t.Errorf("%s: error %t, %q, want %q", c.Name, result.IsError, said, c.says())
			}
			continue
		}
		sharedcorpus.Same(t, c.Name, result.StructuredContent, c.Result["structuredContent"])
		var compact bytes.Buffer
		if err := json.Compact(&compact, []byte(said)); err != nil || compact.String() != said {
			t.Errorf("%s: expected compact JSON text, got %q", c.Name, said)
		}
		sharedcorpus.Same(t, c.Name+": in words", json.RawMessage(said), json.RawMessage(c.Result["content"].([]any)[0].(map[string]any)["text"].(string)))
		if result.IsError || len(result.Content) != 1 {
			t.Errorf("%s: %+v", c.Name, result)
		}
	}
}
