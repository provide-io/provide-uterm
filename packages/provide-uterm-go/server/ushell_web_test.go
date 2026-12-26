//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bufio"
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/url"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/shell"
)

type webPage struct {
	Status   int
	Body     string
	Location *string
}

// smallWeb is every address there is, and what each connection to it asked for.
type smallWeb struct {
	pages   map[string]webPage
	proxy   string // the address of the proxy, which is asked for whole URLs
	mu      sync.Mutex
	dialled []map[string]string
}

func (w *smallWeb) dial(_ context.Context, _, hostPort string) (net.Conn, error) {
	address, _, err := net.SplitHostPort(hostPort)
	if err != nil {
		return nil, err
	}
	near, far := net.Pipe()
	go func() {
		defer func() { _ = far.Close() }()
		req, err := http.ReadRequest(bufio.NewReader(far))
		if err != nil {
			return
		}
		_, _ = io.Copy(io.Discard, req.Body)
		where, asked := "address", "http://"+req.Host+req.URL.RequestURI()
		if address == w.proxy {
			where, asked = "proxy", req.URL.String()
		}
		w.mu.Lock()
		w.dialled = append(w.dialled, map[string]string{where: address, "url": asked})
		w.mu.Unlock()
		w.answer(asked).write(far)
	}()
	return near, nil
}

func (w *smallWeb) answer(asked string) webPage {
	if page, there := w.pages[asked]; there {
		return page
	}
	return webPage{Status: http.StatusNotFound, Body: "nothing here"}
}

func (p webPage) write(to io.Writer) {
	resp := &http.Response{
		StatusCode: p.Status, ProtoMajor: 1, ProtoMinor: 1, Header: http.Header{}, Close: true,
		Body: io.NopCloser(strings.NewReader(p.Body)), ContentLength: int64(len(p.Body)),
	}
	if p.Location != nil {
		resp.Header.Set("Location", *p.Location)
	}
	_ = resp.Write(to)
}

// RoundTrip answers for a shell that goes wherever it is told.
func (w *smallWeb) RoundTrip(req *http.Request) (*http.Response, error) {
	near, far := net.Pipe()
	go func() {
		w.answer(req.URL.String()).write(far)
		_ = far.Close()
	}()
	return http.ReadResponse(bufio.NewReader(near), req)
}

// TestUshellEgressCorpus replays ushellegress_golden: where the commands of ushell
// go, and what the terminal says of it, conformance/EGRESS_GUARD.md §8.
func TestUshellEgressCorpus(t *testing.T) {
	var hosts map[string][]string
	var pages map[string]webPage
	var rows []struct {
		Name, Line, Output string
		Block              *bool
		Proxy              *string
		Dialled            []map[string]string
	}
	decodeCorpus(t, "ushellegress", "hosts", &hosts)
	decodeCorpus(t, "ushellegress", "pages", &pages)
	decodeCorpus(t, "ushellegress", "rows", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	for _, row := range rows {
		web := &smallWeb{pages: pages, proxy: hosts["proxy.example"][0]}
		guard := NewEgressGuard(func(_ context.Context, host string) ([]string, error) {
			if addresses := hosts[host]; addresses != nil {
				return addresses, nil
			}
			return nil, errors.New("no such host")
		}, nil)
		guard.Dial = web.dial
		if row.Proxy != nil {
			proxy, err := egress.ParseProxyURL(egress.ProxyURL(*row.Proxy))
			if err != nil {
				t.Fatal(err)
			}
			guard.Proxy = proxy
		}
		security := serverconfig.SecurityConfig{UshellBlockPrivateAddresses: row.Block != nil && *row.Block}
		transport := UshellWeb(security, guard)
		if (transport == nil) != (row.Dialled == nil) {
			t.Fatalf("%s: a transport of its own: %v", row.Name, transport != nil)
		}
		if transport == nil {
			transport = web
		}
		connector := shell.NewUshellConnector("s1", shell.ConnectorConfig{Web: transport})
		connector.Start()
		connector.PollMessages() // the welcome
		var said strings.Builder
		show := func(frames []shell.Frame) {
			for _, frame := range frames {
				if frame["type"] == "term" {
					said.WriteString(frame["data"].(string))
				}
			}
		}
		show(connector.HandleInput(t.Context(), row.Line+"\r")[1:]) // without the echo
		for deadline := time.Now().Add(5 * time.Second); !strings.HasSuffix(said.String(), shell.Prompt) && time.Now().Before(deadline); {
			time.Sleep(time.Millisecond)
			show(connector.PollMessages())
		}
		connector.Stop()
		if said.String() != row.Output {
			t.Errorf("%s: %q, want %q", row.Name, said.String(), row.Output)
		}
		if len(web.dialled)+len(row.Dialled) > 0 && !reflect.DeepEqual(web.dialled, row.Dialled) {
			t.Errorf("%s: asked %v, want %v", row.Name, web.dialled, row.Dialled)
		}
	}
}

// A request that fails says why, and one that takes too long ends.
func TestAUshellRequestThatFails(t *testing.T) {
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) { return []string{"93.184.215.14"}, nil }, nil)
	guard.Dial = func(ctx context.Context, _, _ string) (net.Conn, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}
	web := UshellWeb(serverconfig.SecurityConfig{UshellBlockPrivateAddresses: true}, guard)
	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	address, _ := url.Parse("http://web.example/")
	req := (&http.Request{Method: http.MethodGet, URL: address, Header: http.Header{}}).WithContext(ctx)
	if _, err := web.RoundTrip(req); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatal(err)
	}
}
