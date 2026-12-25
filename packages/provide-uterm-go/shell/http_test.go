//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/render"
)

// errTransport returns a response whose body cannot be read.
type errTransport struct{}

type errBody struct{}

func (errBody) Read([]byte) (int, error) { return 0, errors.New("read boom") }

func (errTransport) RoundTrip(*http.Request) (*http.Response, error) {
	return &http.Response{StatusCode: http.StatusOK, Body: io.NopCloser(errBody{}), Header: http.Header{}}, nil
}

func served(t *testing.T, handler http.HandlerFunc) string {
	t.Helper()
	srv := httptest.NewServer(handler)
	t.Cleanup(srv.Close)
	return srv.URL
}

func TestRequestsThatFail(t *testing.T) {
	refused := served(t, func(http.ResponseWriter, *http.Request) {})
	for raw, want := range map[string]string{
		"http://":            "invalid URL: it names no host",
		"http://:80/":        "invalid URL: it names no host",
		"HTTP://h:port/":     `invalid URL: invalid port ":port" after host`,
		"http:x":             "invalid URL: it names no host",
		"":                   "unsupported URL scheme (use http:// or https://)",
		refused + "/%zz":     `invalid URL: invalid URL escape "%zz"`,
		"http\x00://a.b":     "unsupported URL scheme (use http:// or https://)",
		"127.0.0.1:80/there": "unsupported URL scheme (use http:// or https://)",
	} {
		_, err := request(t.Context(), http.DefaultTransport, http.MethodGet, raw, nil, 1, time.Minute)
		if err == nil || err.Error() != want {
			t.Errorf("%q: %v, want %s", raw, err, want)
		}
	}
	_, err := request(t.Context(), errTransport{}, http.MethodGet, "http://x", nil, 1, time.Minute)
	if err == nil || err.Error() != "read boom" {
		t.Errorf("a body that cannot be read: %v", err)
	}
	lost := served(t, func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Location", "http://a:b/")
		w.WriteHeader(302)
	})
	if _, err := request(t.Context(), http.DefaultTransport, http.MethodGet, lost, nil, 1, time.Minute); err == nil ||
		!strings.HasPrefix(err.Error(), "invalid URL: invalid port") {
		t.Errorf("a redirect that is no address: %v", err)
	}
}

// The time is that of the whole request, however slowly an answer comes or a
// redirect follows the other.
func TestARequestEndsInTime(t *testing.T) {
	drips := func(w http.ResponseWriter, r *http.Request) {
		for r.Context().Err() == nil {
			_, _ = w.Write([]byte("x"))
			w.(http.Flusher).Flush()
			time.Sleep(10 * time.Millisecond)
		}
	}
	wanders := func(w http.ResponseWriter, r *http.Request) {
		time.Sleep(60 * time.Millisecond)
		http.Redirect(w, r, "/", http.StatusFound)
	}
	for name, handler := range map[string]http.HandlerFunc{"drips": drips, "wanders": wanders} {
		begun := time.Now()
		_, err := request(t.Context(), http.DefaultTransport, http.MethodGet, served(t, handler), nil, 1<<20, 200*time.Millisecond)
		if err == nil || err.Error() != "timed out" || time.Since(begun) > 5*time.Second {
			t.Errorf("%s: %v after %s", name, err, time.Since(begun))
		}
	}
}

// What a HEAD is redirected to is asked by HEAD, and an answer is read as far as
// asked.
func TestWhatIsAskedAndRead(t *testing.T) {
	methods := ""
	address := served(t, func(w http.ResponseWriter, r *http.Request) {
		methods += r.Method + " " + r.Header.Get("User-Agent") + "|"
		if r.URL.Path == "/x" {
			http.Redirect(w, r, "/y", http.StatusSeeOther)
			return
		}
		_, _ = w.Write([]byte("four"))
	})
	if _, err := request(t.Context(), http.DefaultTransport, http.MethodHead, address+"/x", nil, 1, time.Minute); err != nil ||
		methods != "HEAD provide-uterm/1.0|HEAD provide-uterm/1.0|" {
		t.Errorf("asked %s, %v", methods, err)
	}
	for limit, want := range map[int64]string{3: "fou", 4: "four"} {
		got, err := request(t.Context(), http.DefaultTransport, http.MethodGet, address, nil, limit, time.Minute)
		if err != nil || string(got.body) != want || got.more != (limit == 3) {
			t.Errorf("%d bytes: %q more %t, %v", limit, got.body, got.more, err)
		}
	}
}

func TestADownloadHasALongestLength(t *testing.T) {
	size := maxDownload
	address := served(t, func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(bytes.Repeat([]byte("x"), size)) })
	if got, err := download(t.Context(), http.DefaultTransport, address); err != nil || len(got) != size {
		t.Errorf("%d bytes, %v", len(got), err)
	}
	size++
	if _, err := download(t.Context(), http.DefaultTransport, address); err == nil || err.Error() != "longer than 32 MiB" {
		t.Errorf("one more: %v", err)
	}
}

// TestLimitsCorpus compares shellcommands § limits.
func TestLimitsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/shellcommands_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct{ Limits map[string]float64 }
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	here := map[string]float64{
		"download_bytes": maxDownload, "redirects": maxRedirects,
		"fetch_timeout_s": fetchTimeout.Seconds(), "media_timeout_s": mediaTimeout.Seconds(),
		"fps": maxFPS, "cols": render.MaxCols, "rows": render.MaxRows, "recording_frames": maxCastFrames,
		"animation_frames": render.MaxFrames, "animation_pixels": render.MaxPixels,
		"animation_output_chars": render.MaxOutputChars,
	}
	for name, want := range corpus.Limits {
		if here[name] != want {
			t.Errorf("%s is %v, want %v", name, here[name], want)
		}
	}
	if len(here) != len(corpus.Limits) {
		t.Errorf("%d limits, want %d", len(here), len(corpus.Limits))
	}
}

// A fault in a command ends neither the session nor the server.
func TestAFaultInACommandIsAnErrorLine(t *testing.T) {
	d, address := serveBytes(t, nil)
	d.renderImage = func([]byte, int, int, render.ColorMode) ([]string, float64, error) { panic("broken picture") }
	if got := dispatchText(t, d, "render "+address); got != ErrorMsg("render failed: broken picture")+Prompt {
		t.Errorf("%q", got)
	}
}
