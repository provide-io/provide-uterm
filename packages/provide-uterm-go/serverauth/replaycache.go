//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"maps"
	"sync"
)

// replayCacheMaxEntries ports auth_webhook._REPLAY_CACHE_MAX_ENTRIES.
const replayCacheMaxEntries = 4096

// boundedReplayCache knows the signatures of the responses there were, each until
// it is too old to verify (L9 replay protection, layer 1). Port of
// auth_webhook._BoundedReplayCache.
type boundedReplayCache struct {
	maxAgeS    float64
	maxEntries int

	mu   sync.Mutex
	seen map[string]float64 // signature -> when it was signed
}

func newBoundedReplayCache(maxAgeS float64, maxEntries int) *boundedReplayCache {
	return &boundedReplayCache{maxAgeS: maxAgeS, maxEntries: maxEntries, seen: map[string]float64{}}
}

func (c *boundedReplayCache) len() int { return len(c.seen) }

func (c *boundedReplayCache) contains(sig string) bool {
	_, ok := c.seen[sig]
	return ok
}

// seenOrRecord returns true if sig is a replay; otherwise it records it. The time
// that counts is signedAt: a signature of a clock that is ahead verifies for longer
// than maxAgeS after it was first seen. Port of seen_or_record.
func (c *boundedReplayCache) seenOrRecord(sig string, signedAt, now float64) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	maps.DeleteFunc(c.seen, func(_ string, signedAt float64) bool { return now-signedAt > c.maxAgeS })
	if c.contains(sig) {
		return true
	}
	c.seen[sig] = signedAt
	if len(c.seen) > c.maxEntries {
		oldest := sig
		for other, at := range c.seen {
			if at < c.seen[oldest] {
				oldest = other
			}
		}
		delete(c.seen, oldest)
	}
	return false
}
