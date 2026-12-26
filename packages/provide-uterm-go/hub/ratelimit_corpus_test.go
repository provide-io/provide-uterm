//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"fmt"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestRateLimitCorpus replays ratelimit_golden: how often somebody may, and who is
// forgotten when there are too many. The row with a smaller cache is TypeScript's own: the
// size is a constant here.
func TestRateLimitCorpus(t *testing.T) {
	var corpus struct {
		Buckets []struct {
			Name     string
			Rate     float64
			Burst    *float64
			Script   [][2]float64
			Verdicts []bool
		}
		Limiter, Eviction map[string]any
		SelfReset         map[string]any `json:"self_reset"`
	}
	sharedcorpus.Read(t, "ratelimit", &corpus)
	for _, row := range corpus.Buckets {
		clock := NewManualClock(0)
		now := 1000.0
		clock.SetMonotonic(now)
		bucket, verdicts := NewTokenBucket(row.Rate, row.Burst, clock), []bool{}
		for _, step := range row.Script {
			now += step[0]
			clock.SetMonotonic(now)
			for range int(step[1]) {
				verdicts = append(verdicts, bucket.Allow())
			}
		}
		sharedcorpus.Same(t, row.Name, verdicts, row.Verdicts)
	}

	clock := NewManualClock(0)
	limited := func(acquire, send, globally float64) *RateLimiter {
		limiter := NewRateLimiter(acquire, send, clock)
		limiter.acquireBucket = NewTokenBucket(globally, nil, clock)
		limiter.sendBucket = NewTokenBucket(globally, nil, clock)
		return limiter
	}
	four := func(allow func(string) bool, id string) (all []bool) {
		for range 4 {
			all = append(all, allow(id))
		}
		return all
	}
	limiter, all := limited(2, 2, 1000), limited(1000, 1000, 2)
	globally := []bool{}
	for i := range 4 {
		globally = append(globally, all.AllowRESTAcquire(fmt.Sprintf("c%d", i)))
	}
	short := limited(1, 1, 1000)
	four(short.AllowRESTAcquire, "c1")
	sharedcorpus.Same(t, "limiter", map[string]any{
		"per_client": four(limiter.AllowRESTAcquire, "c1"), "other_client": four(limiter.AllowRESTAcquire, "c2"),
		"send": four(limiter.AllowRESTSend, "c1"), "global_verdicts": globally,
		"global_untouched_by_denial": short.acquireBucket.tokens >= 999,
	}, corpus.Limiter)

	limiter = limited(1000, 1000, 1000)
	for i := range RESTClientCacheMax {
		limiter.AllowRESTAcquire(fmt.Sprintf("c%d", i))
	}
	clients := limiter.acquirePerClient
	full := clients.len()
	limiter.AllowRESTAcquire("overflow")
	sharedcorpus.Same(t, "eviction", map[string]any{
		"cache_max": RESTClientCacheMax, "evict_count": RESTClientEvictCount, "size_at_cap": full,
		"size_after_overflow": clients.len(), "overflow_client_kept": clients.contains("overflow"),
		"oldest_evicted": !clients.contains("c0"), "newest_kept": clients.contains(fmt.Sprintf("c%d", RESTClientCacheMax-1)),
	}, corpus.Eviction)

	limiter = limited(1, 1, 1000)
	got := map[string]any{"first": limiter.AllowRESTAcquire("victim"), "second": limiter.AllowRESTAcquire("victim")}
	for i := range RESTClientCacheMax + 1 {
		limiter.AllowRESTAcquire(fmt.Sprintf("noise%d", i))
	}
	got["after_churn"] = limiter.AllowRESTAcquire("victim")
	sharedcorpus.Same(t, "self_reset", got, corpus.SelfReset)
}
