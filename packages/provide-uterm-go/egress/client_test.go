//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"slices"
	"strconv"
	"strings"
	"testing"
	"testing/synctest"
	"time"
)

// redirecting every dial to server is how these tests reach a public name.
func dialling(server *httptest.Server, seen *[]string) DialFunc {
	return func(ctx context.Context, network, address string) (net.Conn, error) {
		*seen = append(*seen, address)
		return (&net.Dialer{}).DialContext(ctx, network, server.Listener.Addr().String())
	}
}

func get(ctx context.Context, t *testing.T, target string) *http.Request {
	t.Helper()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, target, http.NoBody)
	if err != nil {
		t.Fatal(err)
	}
	return req
}

// Nobody has checked where a redirect leads, so it is an answer like any other.
func TestWebhookClientFollowsNoRedirect(t *testing.T) {
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests++
		http.Redirect(w, r, "/elsewhere", http.StatusTemporaryRedirect)
	}))
	defer server.Close()
	var dials []string
	guard := NewGuard(answering("93.184.216.34"), nil)
	guard.Dial = dialling(server, &dials)
	resp, err := guard.WebhookClient(time.Second).Do(get(context.Background(), t, "http://hook.example/in"))
	if err != nil {
		t.Fatal(err)
	}
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusTemporaryRedirect || requests != 1 || len(dials) != 1 {
		t.Errorf("status %d after %d requests over %v", resp.StatusCode, requests, dials)
	}
}

// A refused destination is not connected to, whoever asks for the client.
func TestWebhookClientRefusesMetadata(t *testing.T) {
	var none *Guard
	_, err := none.WebhookClient(time.Second).Do(get(context.Background(), t, "http://169.254.169.254/latest"))
	if !isBlocked(err) {
		t.Errorf("got %v", err)
	}
}

// An exchange is over when its time is, wherever that time went.
func TestExchangeTimesOutAsAWhole(t *testing.T) {
	slow := func(ctx context.Context, _ string) ([]string, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}
	synctest.Test(t, func(t *testing.T) {
		started := time.Now()
		_, err := NewGuard(slow, nil).WebhookClient(time.Second).Exchange(get(t.Context(), t, "http://hook.example/in"))
		if waited := time.Since(started); err == nil || waited != time.Second {
			t.Errorf("%v after %v", err, waited)
		}
	})
}

// What would unpack to more than may be read is not unpacked.
func TestExchangeReadsNoCompressedAnswer(t *testing.T) {
	for encoding, refused := range map[string]bool{"": false, "identity": false, "gzip": true} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if asked := r.Header.Get("Accept-Encoding"); asked != "identity" {
				t.Errorf("asked for %q", asked)
			}
			if encoding != "" {
				w.Header().Set("Content-Encoding", encoding)
			}
			_, _ = w.Write([]byte("{}"))
		}))
		answer, err := NewGuard(nil, nil).WebhookClient(time.Minute).Exchange(get(t.Context(), t, server.URL))
		server.Close()
		if (err != nil) != refused || !refused && (answer.Status != http.StatusOK || string(answer.Body) != "{}") {
			t.Errorf("%q: %d %q %v", encoding, answer.Status, answer.Body, err)
		}
	}
}

// An answer is all there or none: one cut short is an error, and so is the byte
// after the last that may be.
func TestExchangeReadsAWholeAnswerOrNone(t *testing.T) {
	for _, tc := range []struct {
		promised, sent int
		read           bool
	}{
		{MaxAnswerBytes, MaxAnswerBytes, true},
		{MaxAnswerBytes + 1, MaxAnswerBytes + 1, false},
		{10, 9, false},
	} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Content-Length", strconv.Itoa(tc.promised))
			_, _ = w.Write(make([]byte, tc.sent))
		}))
		answer, err := NewGuard(nil, nil).WebhookClient(time.Minute).Exchange(get(t.Context(), t, server.URL))
		server.Close()
		if (err == nil) != tc.read || tc.read && len(answer.Body) != tc.sent {
			t.Errorf("%d of %d bytes: read %d, %v", tc.sent, tc.promised, len(answer.Body), err)
		}
	}
}

// Without a route there is nowhere to go, rather than wherever DNS says.
func TestClientWithoutARoute(t *testing.T) {
	guard := NewGuard(answering("93.184.216.34"), nil)
	_, err := guard.Client(time.Second).Do(get(context.Background(), t, "http://hook.example/in"))
	if err == nil || !strings.Contains(err.Error(), "no address to dial") {
		t.Errorf("got %v", err)
	}
}

// Every address gets a share of the time, so one that never answers leaves some
// for the next, and the last one's failure is the one reported.
func TestClientSharesTheTimeOut(t *testing.T) {
	const timeout = 4 * time.Second
	var shares []time.Duration
	guard := NewGuard(nil, nil)
	guard.Dial = func(ctx context.Context, _, address string) (net.Conn, error) {
		deadline, _ := ctx.Deadline()
		shares = append(shares, time.Until(deadline))
		return nil, errors.New("refused by " + address)
	}
	req := Via(get(context.Background(), t, "http://hook.example:81/in"), Route{Addresses: []string{"10.0.0.1", "::1"}})
	_, err := guard.Client(timeout).Do(req)
	if err == nil || !strings.Contains(err.Error(), "refused by [::1]:81") {
		t.Errorf("got %v", err)
	}
	if len(shares) != 2 || shares[0] > timeout/2 || shares[1] < timeout/4 {
		t.Errorf("shares of the time: %v", shares)
	}
}

// throughTheProxyEnvironment tells the child process of the test below that it
// is one.
const throughTheProxyEnvironment = "EGRESS_TEST_PROXY_ENVIRONMENT"

// The proxies the environment names are ignored: one would resolve the name
// itself. Go reads those variables once per process, hence the child.
func TestClientIgnoresTheProxyEnvironment(t *testing.T) {
	if os.Getenv(throughTheProxyEnvironment) != "" {
		var dials []string
		guard := NewGuard(answering("93.184.216.34"), nil)
		guard.Dial = func(_ context.Context, _, address string) (net.Conn, error) {
			dials = append(dials, address)
			return nil, errors.New("not today")
		}
		for _, target := range []string{"http://hook.example/in", "https://hook.example/in"} {
			if proxy, err := http.ProxyFromEnvironment(get(context.Background(), t, target)); proxy == nil || err != nil {
				t.Fatalf("%s: the environment names no proxy: %v", target, err)
			}
			_, _ = guard.WebhookClient(time.Second).Do(get(context.Background(), t, target))
		}
		if want := []string{"93.184.216.34:80", "93.184.216.34:443"}; !slices.Equal(dials, want) {
			t.Fatalf("dialled %v, want %v", dials, want)
		}
		return
	}
	child := exec.Command(os.Args[0], "-test.run=^TestClientIgnoresTheProxyEnvironment$") //nolint:gosec // this binary
	child.Env = append(slices.DeleteFunc(os.Environ(), func(variable string) bool {
		name, _, _ := strings.Cut(variable, "=") // of whoever runs this, in either spelling
		return strings.HasSuffix(strings.ToUpper(name), "_PROXY")
	}), throughTheProxyEnvironment+"=1",
		"HTTP_PROXY=http://proxy.example:3128", "HTTPS_PROXY=http://proxy.example:3128",
		"ALL_PROXY=http://proxy.example:3128")
	if output, err := child.CombinedOutput(); err != nil {
		t.Errorf("%v\n%s", err, output)
	}
}
