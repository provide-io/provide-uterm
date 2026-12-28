//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"strings"
	"sync"
	"testing"
)

type corpusPage struct {
	Status   int
	Location *string
	Body     []byte `json:"body_base64"`
}

type corpusRequest struct{ Method, Path, Body string }

type corpusLine struct {
	Name, Line string
	Pages      map[string]corpusPage
	Asked      []corpusRequest
	Output     *string
	Animation  *struct {
		Frames []string
		FPS    float64
		Loop   bool
	}
}

// corpusServer has the pages of one row, and takes note of what it is asked.
type corpusServer struct {
	*httptest.Server
	mu    sync.Mutex
	pages map[string]corpusPage
	asked []corpusRequest
}

func newCorpusServer(t *testing.T) *corpusServer {
	t.Helper()
	s := &corpusServer{}
	s.Server = httptest.NewTestServer(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		s.mu.Lock()
		defer s.mu.Unlock()
		s.asked = append(s.asked, corpusRequest{r.Method, r.URL.Path, string(body)})
		page, there := s.pages[r.URL.Path]
		if !there {
			page = corpusPage{Status: http.StatusNotFound, Body: []byte("nothing here")}
		}
		if page.Location != nil {
			w.Header()["Location"] = []string{strings.ReplaceAll(*page.Location, "{base}", s.URL)}
		}
		w.WriteHeader(page.Status)
		_, _ = w.Write(page.Body)
	}))
	return s
}

// TestShellCommandsCorpus replays shellcommands_golden: what `fetch`, `render` and
// `cast` ask of the web, and what they write.
func TestShellCommandsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/shellcommands_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct{ URLs, Fetch, Flags, Cast, Render, Unknown []corpusLine }
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	server := newCorpusServer(t)
	for section, rows := range map[string][]corpusLine{
		"urls": corpus.URLs, "fetch": corpus.Fetch, "flags": corpus.Flags, "cast": corpus.Cast, "render": corpus.Render,
		"unknown": corpus.Unknown,
	} {
		if len(rows) == 0 {
			t.Errorf("no %s", section)
		}
		for _, row := range rows {
			server.pages, server.asked = row.Pages, []corpusRequest{}
			dispatcher := NewCommandDispatcher(nil)
			dispatcher.web = server.Client().Transport
			got := dispatcher.Dispatch(t.Context(), strings.ReplaceAll(row.Line, "{base}", server.URL))
			if !reflect.DeepEqual(server.asked, row.Asked) {
				t.Errorf("%s: %s: asked %q, want %q", section, row.Name, server.asked, row.Asked)
			}
			switch {
			case row.Output != nil:
				if text := strings.Join(got.Text, ""); got.Animated != nil || text != *row.Output {
					t.Errorf("%s: %s:\n got %.300q\nwant %.300q", section, row.Name, text, *row.Output)
				}
			case got.Animated == nil:
				t.Errorf("%s: %s: no animation, but %.300q", section, row.Name, got.Text)
			case !reflect.DeepEqual(*got.Animated, AnimatedResult{row.Animation.Frames, row.Animation.FPS, row.Animation.Loop}):
				t.Errorf("%s: %s:\n got %.300v\nwant %.300v", section, row.Name, *got.Animated, *row.Animation)
			}
		}
	}
}
