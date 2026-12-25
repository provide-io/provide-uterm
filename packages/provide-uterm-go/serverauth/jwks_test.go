//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"encoding/base64"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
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

// A key set is fetched once and believed for a while: a key withdrawn from it
// stops verifying, a new one starts to, and tokens that name unknown keys
// cannot make the server fetch without end.
func TestAKeySetIsFetchedAnew(t *testing.T) {
	set := &published{kids: []string{"old"}}
	server := httptest.NewServer(set)
	defer server.Close()
	now := time.Unix(1_800_000_000, 0)
	keys := newKeySet(server.URL, nil, func() time.Time { return now })
	for _, step := range []struct {
		name    string
		wait    time.Duration
		kids    []string
		down    bool
		kid     string
		found   bool
		fetches int
	}{
		{"the first token", 0, []string{"old"}, false, "old", true, 1},
		{"the next", time.Second, []string{"old"}, false, "old", true, 1},
		{"an unknown key right after a fetch", 0, []string{"new"}, false, "new", false, 1},
		{"the same key later", jwksCooldown, []string{"new"}, false, "new", true, 2},
		{"the withdrawn key", 0, []string{"new"}, false, "old", false, 2},
		{"a token that names none", 0, []string{"new"}, false, "", false, 2},
		{"an unknown key while the set is down", jwksCooldown, []string{"new"}, true, "newer", false, 3},
		{"a known one meanwhile", 0, []string{"new"}, true, "new", true, 3},
		{"after its time, with the set down", jwksLifespan, []string{"new"}, true, "new", false, 4},
		{"after its time", 0, []string{"newest"}, false, "new", false, 5},
	} {
		now = now.Add(step.wait)
		set.kids, set.down = step.kids, step.down
		_, err := keys.key(context.Background(), step.kid)
		if (err == nil) != step.found || set.fetches != step.fetches {
			t.Errorf("%s: %v after %d fetches, want found %t after %d", step.name, err, set.fetches, step.found, step.fetches)
		}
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
	started := time.Now()
	var asked atomic.Int32
	keys := newKeySet(server.URL, nil, func() time.Time {
		if asked.Add(1) <= tokens {
			arrived <- struct{}{}
			return started
		}
		return started.Add(time.Second)
	})
	var wg sync.WaitGroup
	for range tokens {
		wg.Go(func() {
			if _, err := keys.key(context.Background(), "k"); err == nil {
				t.Error("a key came out of nothing")
			}
		})
	}
	wg.Wait()
	if fetches.Load() != 1 {
		t.Errorf("%d fetches", fetches.Load())
	}
}
