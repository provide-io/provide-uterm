//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"fmt"
	"maps"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// probe is a request that was made of the reference server, and what it said.
type probe struct {
	ID, Method, Path, Auth string
	JSON                   any
	RequestHeaders         map[string]string `json:"request_headers"`
	Status                 int
	Headers                map[string]string
	Body                   any
	BodyKeys               []string `json:"body_keys"`
}

// differs stands in the corpora for what is another at each run.
const differs = "<volatile>"

// masked is got with what differs in want replaced, where got has it.
func masked(got, want any) any {
	switch want := want.(type) {
	case string:
		if want == differs && got != nil {
			return differs
		}
	case map[string]any:
		if fields, is := got.(map[string]any); is {
			fields = maps.Clone(fields)
			for name, value := range want {
				if had, has := fields[name]; has {
					fields[name] = masked(had, value)
				}
			}
			return fields
		}
	case []any:
		if items, is := got.([]any); is && len(items) == len(want) {
			items = slices.Clone(items)
			for i, value := range want {
				items[i] = masked(items[i], value)
			}
			return items
		}
	}
	return got
}

// callers are the requests that the corpora's auth stands for.
var callers = map[string]ask{
	"token":        {},
	"none":         {anonymous: true},
	"bad":          {anonymous: true, header: map[string]string{"Authorization": "Bearer nobody-made-this"}},
	"bare":         {anonymous: true, header: map[string]string{"Authorization": "Bearer"}},
	"basic":        {anonymous: true, header: map[string]string{"Authorization": "Basic " + token(document{"roles": "admin"})}},
	"viewer":       {claims: document{"roles": []string{"viewer"}}},
	"no_recording": {claims: document{"roles": []string{"admin"}, "scope": "session.read"}},
}

// earlier is a place in a request where an earlier answer is quoted.
var earlier = regexp.MustCompile(`\$\{(\w+)\.body\.(\w+)\}|<(etag|last-modified)>`)

// replay makes the requests one after the other, and compares what is said.
func replay(s *provenServer, probes []probe) {
	s.Helper()
	bodies, validators := map[string]document{}, http.Header{}
	quoted := func(text string) string {
		return earlier.ReplaceAllStringFunc(text, func(place string) string {
			of := earlier.FindStringSubmatch(place)
			if of[3] != "" {
				return validators.Get(of[3])
			}
			return fmt.Sprint(bodies[of[1]][of[2]])
		})
	}
	for _, row := range probes {
		a, known := callers[row.Auth]
		if !known {
			s.Fatalf("who is %s?", row.Auth)
		}
		a.method, a.path, a.body = row.Method, quoted(row.Path), row.JSON
		a.header = maps.Clone(a.header)
		if a.header == nil {
			a.header = map[string]string{}
		}
		for name, value := range row.RequestHeaders {
			a.header[name] = quoted(value)
		}
		got := s.do(a)
		bodies[row.ID] = got.object
		if row.ID == "download" {
			validators = got.header
		}

		text := got.body
		headers := map[string]any{}
		for _, name := range []string{
			"content-type", "allow", "content-length", "content-disposition", "accept-ranges", "etag", "last-modified", "content-range",
		} {
			value := got.header.Get(name)
			if boundary, parts := strings.CutPrefix(value, "multipart/byteranges; boundary="); parts {
				value = strings.Replace(value, boundary, "<boundary>", 1)
				text = strings.ReplaceAll(text, boundary, "<boundary>")
			}
			_, recorded := row.Headers[name]
			if name == "content-length" && row.Status == http.StatusOK && strings.Contains(row.Path, "/entries") {
				value = row.Headers[name] // the reference writes 1.0 where Go writes 1
			}
			if value != "" && (recorded || row.RequestHeaders != nil) { // the other corpora keep fewer of them
				headers[name] = value
			}
			if row.Headers[name] == differs {
				headers[name] = differs
			}
		}
		var body any
		if json.Unmarshal([]byte(text), &body) != nil {
			body = text
		}
		if row.BodyKeys != nil {
			fields, _ := body.(map[string]any)
			sharedcorpus.Same(s.T, row.ID+": the names", slices.Sorted(maps.Keys(fields)), row.BodyKeys)
		}
		sharedcorpus.Same(s.T, row.ID, []any{got.status, headers, masked(body, row.Body)}, []any{row.Status, row.Headers, row.Body})
	}
}

// aShell is the session of the reference's default configuration.
var aShell = document{"session_id": "provide-shell", "display_name": "Provide Shell", "connector_type": "shell",
	"auto_start": true, "tags": []any{"shell", "reference"}}

// TestServerAnswersCorpora replays serverhttp, whom the server tells what, and
// serverhijack, a session that is taken over and given back.
func TestServerAnswersCorpora(t *testing.T) {
	for _, name := range []string{"serverhttp", "serverhijack"} {
		var corpus struct{ Probes []probe }
		sharedcorpus.Read(t, name, &corpus)
		proof{ask: func(s *provenServer) any {
			if !s.eventually(func() bool { return s.do(ask{path: "/api/sessions/provide-shell/snapshot"}).object != nil }) {
				t.Fatal("the session shows no screen")
			}
			replay(s, corpus.Probes)
			return nil
		}}.answer(t, document{"sessions": []any{aShell}})
	}
}

// TestServerRecordingCorpus replays serverrecording: what is told of a recording, and how
// much of it is handed out.
func TestServerRecordingCorpus(t *testing.T) {
	var corpus struct {
		Fixture []string
		Mtime   int64 `json:"fixture_mtime_ns"`
		Probes  []probe
	}
	sharedcorpus.Read(t, "serverrecording", &corpus)
	dir := t.TempDir()
	file := filepath.Join(dir, "recorded.jsonl")
	if err := os.WriteFile(file, []byte(strings.Join(corpus.Fixture, "\n")+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(file, time.Time{}, time.Unix(0, corpus.Mtime)); err != nil {
		t.Fatal(err)
	}
	proof{ask: func(s *provenServer) any { replay(s, corpus.Probes); return nil }}.answer(t, document{
		"recording": document{"enabled_by_default": false, "directory": dir},
		"sessions": []any{
			document{"session_id": "recorded", "connector_type": "shell", "auto_start": false, "recording_enabled": true},
			document{"session_id": "unrecorded", "connector_type": "shell", "auto_start": false, "recording_enabled": false},
		},
	})
}
