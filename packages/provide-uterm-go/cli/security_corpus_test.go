//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"reflect"
	"strconv"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// inspectCorpus is security_inspect_golden.json, recorded from the reference by
// packages/provide-uterm-ts/testdata/gen_security_inspect_golden.py.
func inspectCorpus(t *testing.T, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_inspect_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], into); err != nil {
		t.Fatal(err)
	}
	if reflect.ValueOf(into).Elem().Len() == 0 {
		t.Fatalf("%s has no rows", section)
	}
}

// inspectProxy serves the inspect handler in front of target and returns its
// address and what it prints.
func inspectProxy(t *testing.T, target http.HandlerFunc) (string, *bytes.Buffer) {
	t.Helper()
	upstream := httptest.NewServer(target)
	t.Cleanup(upstream.Close)
	port, _ := strconv.Atoi(upstream.URL[strings.LastIndex(upstream.URL, ":")+1:])
	printed := &bytes.Buffer{}
	sess := &inspectSession{
		client: mustConnectDiscardTunnel(t), gate: tunnelclient.NewInterceptGate(30, "forward"),
		targetPort: port, errw: printed,
	}
	proxy := httptest.NewServer(http.HandlerFunc(sess.handle))
	t.Cleanup(proxy.Close)
	return strings.TrimPrefix(proxy.URL, "http://"), printed
}

func TestLogLineCorpus(t *testing.T) {
	var rows []struct{ Name, Method, URL, Line string }
	inspectCorpus(t, "log_lines", &rows)
	for _, row := range rows {
		if got := tunnelclient.FormatLogLine(row.Method, row.URL, 200, 1, 0); got != row.Line {
			t.Errorf("%s: %q, want %q", row.Name, got, row.Line)
		}
	}
}

// TestRequestPathCorpus sends each path as it was sent to the reference and
// compares what the target is asked for and what is printed.
func TestRequestPathCorpus(t *testing.T) {
	var rows []struct {
		Name, Path, Forwarded string
		Raw                   *string
	}
	inspectCorpus(t, "request_paths", &rows)
	for _, row := range rows {
		if row.Raw == nil {
			if got := requestPath(&http.Request{URL: &url.URL{Path: row.Path}}); got != row.Forwarded {
				t.Errorf("%s: %q, want %q", row.Name, got, row.Forwarded)
			}
			continue
		}
		asked := make(chan string, 1)
		addr, printed := inspectProxy(t, func(_ http.ResponseWriter, r *http.Request) { asked <- r.RequestURI })
		conn, err := net.Dial("tcp", addr)
		if err != nil {
			t.Fatal(err)
		}
		var raw []byte
		for _, char := range *row.Raw {
			raw = append(raw, byte(char)) // Latin-1: one character a byte
		}
		_, _ = fmt.Fprintf(conn, "GET %s?q=1 HTTP/1.1\r\nHost: proxy\r\nConnection: close\r\n\r\n", raw)
		_, _ = io.Copy(io.Discard, bufio.NewReader(conn))
		_ = conn.Close()
		select {
		case got := <-asked:
			if got != row.Forwarded+"?q=1" {
				t.Errorf("%s: asked for %q, want %q", row.Name, got, row.Forwarded+"?q=1")
			}
		default:
			t.Errorf("%s: the target was not asked", row.Name)
		}
		if want := "GET " + row.Forwarded + " ("; strings.Count(printed.String(), want) != 2 {
			t.Errorf("%s: printed %q", row.Name, printed.String())
		}
	}
}

// A path keeps its meaning whatever printable character it holds.
func TestForwardedPathKeepsEveryPrintableCharacter(t *testing.T) {
	sent := `/a%2Fb/#"<>\^` + "`{|}~!$&'()*+,;=:@[]"
	asked := make(chan string, 1)
	addr, _ := inspectProxy(t, func(_ http.ResponseWriter, r *http.Request) { asked <- r.RequestURI })
	conn, err := net.Dial("tcp", addr)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = fmt.Fprintf(conn, "GET %s?a#b HTTP/1.1\r\nHost: proxy\r\nConnection: close\r\n\r\n", sent)
	_, _ = io.Copy(io.Discard, conn)
	_ = conn.Close()
	want := `/a%2Fb/%23%22%3C%3E%5C%5E%60%7B%7C%7D~!$&'()*+,;=:@[]?a%23b`
	if got := <-asked; got != want {
		t.Errorf("asked for %q, want %q", got, want)
	}
}

func TestRequestHeaderCorpus(t *testing.T) {
	var rows []struct {
		Name               string
		Headers, Forwarded map[string]string
	}
	inspectCorpus(t, "request_headers", &rows)
	for _, row := range rows {
		if got := filterHeaders(row.Headers, connectionRequestHeaders); !reflect.DeepEqual(got, row.Forwarded) {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Forwarded)
		}
	}
}

// Go holds headers by name, so the lines of a name keep their order and names
// have none.
func TestResponseHeaderCorpus(t *testing.T) {
	var rows []struct {
		Name               string
		Headers, Forwarded [][2]string
	}
	inspectCorpus(t, "response_headers", &rows)
	byName := func(lines [][2]string) http.Header {
		headers := http.Header{}
		for _, line := range lines {
			headers.Add(line[0], line[1])
		}
		return headers
	}
	for _, row := range rows {
		if got, want := forwardedResponseHeaders(byName(row.Headers)), byName(row.Forwarded); !reflect.DeepEqual(got, want) {
			t.Errorf("%s: %v, want %v", row.Name, got, want)
		}
	}
}

// The body goes back decoded, so it must have been decoded whatever encodings
// the client says it takes.
func TestInspectPassesAnEncodedBodyBackDecoded(t *testing.T) {
	addr, _ := inspectProxy(t, func(w http.ResponseWriter, r *http.Request) {
		if !strings.Contains(r.Header.Get("Accept-Encoding"), "gzip") {
			_, _ = io.WriteString(w, "hello")
			return
		}
		w.Header().Set("Content-Encoding", "gzip")
		zip := gzip.NewWriter(w)
		_, _ = io.WriteString(zip, "hello")
		_ = zip.Close()
	})
	req, _ := http.NewRequest(http.MethodGet, "http://"+addr+"/", nil)
	req.Header.Set("Accept-Encoding", "gzip, br")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }()
	body, err := io.ReadAll(resp.Body)
	if err != nil || string(body) != "hello" || resp.Header.Get("Content-Encoding") != "" {
		t.Errorf("body %q, %v, headers %v", body, err, resp.Header)
	}
}
