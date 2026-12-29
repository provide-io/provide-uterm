//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"maps"
	"math"
	"sync"
)

// replayCacheMaxEntries ports auth_webhook._REPLAY_CACHE_MAX_ENTRIES.
const replayCacheMaxEntries = 4096

// boundedReplayCache knows the digests of the responses there were in the last
// maxAgeS (L9 replay protection, layer 1). Past maxEntries the oldest goes, and
// could be replayed for as long as its timestamp is still good. Port of
// auth_webhook._BoundedReplayCache.
type boundedReplayCache struct {
	maxAgeS    float64
	maxEntries int

	mu   sync.Mutex
	seen map[string]float64 // digest -> when it was first seen
}

func newBoundedReplayCache(maxAgeS float64, maxEntries int) *boundedReplayCache {
	return &boundedReplayCache{maxAgeS: maxAgeS, maxEntries: maxEntries, seen: map[string]float64{}}
}

func (c *boundedReplayCache) len() int { return len(c.seen) }

func (c *boundedReplayCache) contains(digest string) bool {
	_, ok := c.seen[digest]
	return ok
}

// seenOrRecord returns true if digest is a replay; otherwise it records it. Port
// of seen_or_record.
func (c *boundedReplayCache) seenOrRecord(digest string, now float64) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	maps.DeleteFunc(c.seen, func(_ string, at float64) bool { return now-at > c.maxAgeS })
	if c.contains(digest) {
		return true
	}
	if len(c.seen) >= c.maxEntries {
		oldest, first := "", math.Inf(1)
		for other, at := range c.seen {
			if at < first {
				oldest, first = other, at
			}
		}
		delete(c.seen, oldest)
	}
	c.seen[digest] = now
	return false
}
