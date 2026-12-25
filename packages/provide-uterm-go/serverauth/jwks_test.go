//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"encoding/base64"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// published serves a key set of the kids it holds, and counts the fetches.
type published struct {
	kids    []string
	fetches int
	down    bool
}

func (p *published) ServeHTTP(w http.ResponseWriter, _ *http.Request) {
	p.fetches++
	if p.down {
		w.WriteHeader(http.StatusBadGateway)
		return
	}
	var keys []string
	for _, kid := range p.kids {
		keys = append(keys, fmt.Sprintf(`{"kty":"oct","kid":%q,"k":%q}`, kid, base64.RawURLEncoding.EncodeToString([]byte(testKey))))
	}
	_, _ = fmt.Fprintf(w, `{"keys":[%s]}`, strings.Join(keys, ","))
}

// TestJWKSCacheCorpus replays timelines of what an issuer publishes and what the
// tokens name: a withdrawn key stops verifying, a new one starts to, and neither
// made-up keys nor a broken issuer make the server fetch without end.
func TestJWKSCacheCorpus(t *testing.T) {
	var timelines []struct {
		Name  string
		Steps []struct {
			At        float64
			Kid       string
			Published []string // null while the issuer is down
			Fetched   bool
			Found     bool
		}
	}
	securityCorpus(t, "jwks_cache", &timelines)
	for _, line := range timelines {
		set := &published{}
		server := httptest.NewServer(set)
		start := time.Unix(1_800_000_000, 0)
		now := start
		keys := newKeySet(server.URL, nil, func() time.Time { return now })
		for _, step := range line.Steps {
			now = start.Add(time.Duration(step.At * float64(time.Second)))
			set.kids, set.down, set.fetches = step.Published, step.Published == nil, 0
			_, err := keys.key(step.Kid)
			if (err == nil) != step.Found || (set.fetches == 1) != step.Fetched || set.fetches > 1 {
				t.Errorf("%s, %s at %v: %v after %d fetches", line.Name, step.Kid, step.At, err, set.fetches)
			}
		}
		server.Close()
	}
}

// TestJWKSFetchCorpus: only a 200 from the URL itself, no longer than may be, is a
// key set, and it may be on a private network.
func TestJWKSFetchCorpus(t *testing.T) {
	var corpus struct {
		URL      string
		Resolved []string
		Limits   struct {
			AnswerBytes int     `json:"answer_bytes"`
			Fetch       float64 `json:"fetch_s"`
			Lifespan    float64 `json:"lifespan_s"`
			Cooldown    float64 `json:"unknown_key_cooldown_s"`
			Backoff     float64 `json:"failure_backoff_s"`
		}
		Cases []struct {
			Name     string
			Status   int
			Headers  map[string]string
			Body     string
			PaddedTo int `json:"padded_to"`
			Requests []string
			Key      *string
		}
	}
	securityCorpus(t, "jwks_fetch", &corpus)
	limits := corpus.Limits
	if limits.AnswerBytes != egress.MaxAnswerBytes || limits.Fetch != jwksTimeout.Seconds() ||
		limits.Lifespan != jwksLifespan.Seconds() || limits.Cooldown != jwksCooldown.Seconds() ||
		limits.Backoff != jwksBackoff.Seconds() {
		t.Errorf("limits: %+v", limits)
	}
	for _, row := range corpus.Cases {
		var requests []string
		server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			requests = append(requests, r.Method+" https://"+r.Host+r.URL.Path)
			for name, value := range row.Headers {
				w.Header().Set(name, value)
			}
			w.WriteHeader(row.Status)
			_, _ = w.Write([]byte(row.Body + strings.Repeat(" ", max(0, row.PaddedTo-len(row.Body)))))
		}))
		guard := egress.NewGuard(func(context.Context, string) ([]string, error) { return corpus.Resolved, nil }, nil)
		guard.TLS = server.Client().Transport.(*http.Transport).TLSClientConfig.Clone()
		guard.TLS.ServerName = "example.com" // whom the test server's certificate is for
		guard.Dial = func(ctx context.Context, network, address string) (net.Conn, error) {
			if host, _, _ := net.SplitHostPort(address); !slices.Contains(corpus.Resolved, host) {
				t.Errorf("%s: dialed %s", row.Name, address)
			}
			return (&net.Dialer{}).DialContext(ctx, network, server.Listener.Addr().String())
		}
		_, err := newKeySet(corpus.URL, guard, time.Now).key("k1")
		server.Close()
		if (err == nil) != (row.Key != nil) || !slices.Equal(requests, row.Requests) {
			t.Errorf("%s: %v after %v", row.Name, err, requests)
		}
	}
}

// An issuer that hangs, asked about a key somebody made up, holds up nobody whose
// key is known.
func TestAKnownKeyWaitsForNoFetch(t *testing.T) {
	asked, answer := make(chan struct{}), make(chan struct{})
	set := &published{kids: []string{"known"}}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if set.fetches == 1 {
			close(asked)
			<-answer
		}
		set.ServeHTTP(w, r)
	}))
	defer server.Close()
	var later atomic.Bool
	started := time.Now()
	keys := newKeySet(server.URL, nil, func() time.Time {
		if later.Load() {
			return started.Add(jwksCooldown)
		}
		return started
	})
	if _, err := keys.key("known"); err != nil {
		t.Fatal(err)
	}
	later.Store(true)
	refused := make(chan error)
	go func() {
		_, err := keys.key("made-up")
		refused <- err
	}()
	<-asked
	known := make(chan error, 1)
	go func() {
		_, err := keys.key("known")
		known <- err
	}()
	select {
	case err := <-known:
		if err != nil {
			t.Error(err)
		}
	case <-time.After(10 * time.Second):
		t.Error("a known key waited for the fetch")
	}
	close(answer)
	if err := <-refused; err == nil {
		t.Error("a made-up key was found")
	}
}

// Only keys for signatures count, and only those that a token can name.
func TestAKeySetsOtherKeysAreSkipped(t *testing.T) {
	const key = `"kty":"oct","k":"c2VjcmV0"`
	keys, err := newKeySet(serving(t, `{"keys":[{`+key+`,"kid":"plain"},{`+key+`,"kid":"sig","use":"sig"},`+
		`{`+key+`,"kid":"enc","use":"enc"},{`+key+`}]}`), nil, time.Now).fetch(context.Background())
	if err != nil || len(keys) != 2 || keys["plain"] == nil || keys["sig"] == nil {
		t.Errorf("%v, %v", keys, err)
	}
}

// Tokens that wait for a key set which cannot be had are all refused by the one
// fetch, however many there are.
func TestTokensShareAFailedFetch(t *testing.T) {
	const tokens = 5
	var fetches atomic.Int32
	arrived := make(chan struct{}, tokens)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		fetches.Add(1)
		for range tokens {
			<-arrived
		}
		w.WriteHeader(http.StatusBadGateway)
	}))
	defer server.Close()
	keys := newKeySet(server.URL, nil, func() time.Time {
		select { // one look at the clock for each token
		case arrived <- struct{}{}:
		default:
		}
		return time.Now()
	})
	var wg sync.WaitGroup
	for range tokens {
		wg.Go(func() {
			if _, err := keys.key("k"); err == nil {
				t.Error("a key came out of nothing")
			}
		})
	}
	wg.Wait()
	if fetches.Load() != 1 {
		t.Errorf("%d fetches", fetches.Load())
	}
}
