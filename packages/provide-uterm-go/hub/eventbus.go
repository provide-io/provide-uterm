//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"errors"
	"fmt"
	"log/slog"
	"maps"
	"regexp"
	"strconv"
	"sync"
	"sync/atomic"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/patterns"
)

// Subscription is a single active event-bus watcher. Port of the Python
// _Subscription dataclass. What was delivered waits here, up to the number and
// the bytes that the bus allows, until it is taken.
type Subscription struct {
	ID         string
	WorkerID   string
	eventTypes map[string]bool // nil = accept all types
	pattern    *regexp.Regexp  // nil = no text filter

	beyondWorker bool // stays when the worker goes, for the next one

	// Atomic because deliver runs OUTSIDE the bus lock -- Enqueue copies the
	// target list under b.mu and releases it before delivering, so two
	// producers for one worker increment this concurrently. A plain int is a
	// data race there, which -race reports and which can lose counts.
	dropped atomic.Int64

	mu          sync.Mutex
	queue       []queuedEvent
	queuedBytes int
	ended       bool          // the sentinel is in, nothing follows it
	ready       chan struct{} // has a value while the queue has something

	// The bus this subscription came from, for PendingOverride.
	bus *EventBus
}

// Dropped returns the number of events dropped for this subscription.
func (s *Subscription) Dropped() int { return int(s.dropped.Load()) }

// Pending reports how many events are buffered here and not yet consumed.
//
// Reads through the bus so a harness can state that a producer never falls
// quiet, rather than racing one -- see [EventBus.PendingOverride].
func (s *Subscription) Pending() int {
	if s.bus != nil && s.bus.PendingOverride != nil {
		if n, ok := s.bus.PendingOverride(s.WorkerID); ok {
			return n
		}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.queue)
}

// EventBus is the real-time event fanout layer. Port of
// provide.uterm.server.bridge.hub.event_bus.EventBus.
//
// Subscribers open a watch; the hub calls Enqueue (outside the hub lock) to
// deliver events, which never waits for a subscriber. On worker disconnect the hub
// calls CloseWorker to push a nil sentinel and release all that worker's
// subscribers.
//
// Deviation: the Python bus relies on the single event loop; this port guards
// the subscription registry and each queue with a mutex so it is safe under
// -race.
type EventBus struct {
	maxQueueDepth           int
	maxQueueBytes           int
	maxSubscribersPerWorker int
	maxPatternLength        int
	maxMatchInputChars      int
	onMetric                func(name string, value int)
	logger                  *slog.Logger

	// PendingOverride, when set, answers [Subscription.Pending] for the workers
	// it recognises; nil in production.
	//
	// It exists for the differential fan-out scenarios. They assert that a
	// member is reported cut short when output is STILL QUEUED as the collect
	// exits, and proving that by out-producing the collector is a scheduling
	// race rather than a test: the harness measured 3 of 40 collects draining
	// dry with one producer, and after being hardened to four it still reached
	// CI as `total_response_deadline.failed_members=[] want=["w1"]`. Stating
	// the depth directly tests the derivation itself, which is the actual
	// contract. TypeScript and C# already express it this way in their
	// harnesses; this is the seam Go lacked.
	PendingOverride func(workerID string) (int, bool)

	mu     sync.Mutex
	subs   map[string][]*Subscription
	nextID atomic.Uint64
}

// EventBusOptions configures an [EventBus]. Zero values select the Python
// defaults (queue depth 500 and 1 MiB, 100 subscribers/worker, pattern length 512, match
// input 8192).
type EventBusOptions struct {
	MaxQueueDepth           int
	MaxQueueBytes           int // of the compact JSON of what a subscriber has not taken
	MaxSubscribersPerWorker int
	MaxPatternLength        int
	MaxMatchInputChars      int
	OnMetric                func(name string, value int)
	Logger                  *slog.Logger
}

// NewEventBus builds an event bus with the given options.
func NewEventBus(opts EventBusOptions) *EventBus {
	pick := func(v, def int) int {
		if v < 1 {
			return def
		}
		return v
	}
	return &EventBus{
		maxQueueDepth:           pick(opts.MaxQueueDepth, 500),
		maxQueueBytes:           pick(opts.MaxQueueBytes, 1024*1024),
		maxSubscribersPerWorker: pick(opts.MaxSubscribersPerWorker, 100),
		maxPatternLength:        pick(opts.MaxPatternLength, defaultMaxPatternLength),
		maxMatchInputChars:      pick(opts.MaxMatchInputChars, defaultMaxMatchInputChars),
		onMetric:                opts.OnMetric,
		logger:                  loggerOrDefault(opts.Logger),
		subs:                    map[string][]*Subscription{},
	}
}

// Enqueue delivers event to all subscribers for workerID. Port of _enqueue:
// takes a snapshot of the targets under lock then delivers lock-free. A panic
// in delivery is recovered and logged so it never propagates to the caller.
func (b *EventBus) Enqueue(workerID string, event map[string]any) {
	defer func() {
		if r := recover(); r != nil {
			b.logger.Warn("event_bus_enqueue_error", "worker_id", workerID, "error", r)
		}
	}()
	b.mu.Lock()
	targets := append([]*Subscription(nil), b.subs[workerID]...)
	b.mu.Unlock()
	// The limit is the same for everybody: what fits one fits all of them.
	fit := sync.OnceValues(func() (map[string]any, int) {
		item := map[string]any{"worker_id": workerID}
		maps.Copy(item, event)
		item, size, ok := fitEvent(item, b.maxQueueBytes)
		if !ok {
			return nil, 0
		}
		return item, size
	})
	for _, sub := range targets {
		if !b.wants(sub, event) {
			continue
		}
		item, size := fit()
		if item == nil {
			b.recordDrops(sub, 1)
			continue
		}
		b.deliver(sub, maps.Clone(item), size)
	}
}

// wants reports whether event passes the filters of sub.
func (b *EventBus) wants(sub *Subscription, event map[string]any) bool {
	if sub.eventTypes != nil {
		t, _ := event["type"].(string)
		if !sub.eventTypes[t] {
			return false
		}
	}
	return sub.pattern == nil || screenMatches(event, sub.pattern, b.maxMatchInputChars)
}

// deliver enqueues item, of size bytes, with ring-buffer (drop-oldest) overflow
// semantics. Port of _deliver.
func (b *EventBus) deliver(sub *Subscription, item map[string]any, size int) {
	b.recordDrops(sub, sub.put(queuedEvent{event: item, bytes: size}, b.maxQueueDepth, b.maxQueueBytes))
}

// recordDrops counts n events that sub did not get. Port of _record_drop.
func (b *EventBus) recordDrops(sub *Subscription, n int) {
	sub.dropped.Add(int64(n))
	for range n {
		if b.onMetric != nil {
			b.onMetric("event_bus_subscriber_drop_total", 1)
		}
	}
}

// extractScreen pulls event["data"]["screen"] as a string, defaulting to "".
func extractScreen(event map[string]any) string {
	data, ok := event["data"].(map[string]any)
	if !ok {
		return ""
	}
	sv, ok := data["screen"]
	if !ok {
		return ""
	}
	if s, ok := sv.(string); ok {
		return s
	}
	return fmt.Sprint(sv)
}

// CloseWorker signals end-of-stream to all subscribers for workerID by pushing
// a nil sentinel and removing them, but for those of [EventBus.WatchSession]. The
// oldest event makes room for the sentinel if the queue is full. Port of close_worker.
func (b *EventBus) CloseWorker(workerID string) {
	var staying, ending []*Subscription
	b.mu.Lock()
	for _, sub := range b.subs[workerID] {
		if sub.beyondWorker {
			staying = append(staying, sub)
		} else {
			ending = append(ending, sub)
		}
	}
	delete(b.subs, workerID)
	if len(staying) > 0 {
		b.subs[workerID] = staying
	}
	b.mu.Unlock()
	for _, sub := range ending {
		b.deliver(sub, nil, 0)
	}
}

// ErrTooManyWatchers reports that a worker is watched by as many as may.
var ErrTooManyWatchers = errors.New("too many watchers of this session")

// Watch registers a subscription for workerID and returns it plus a remove
// function that unsubscribes (idempotent). eventTypes nil accepts all types;
// pattern nil skips text filtering. Without room for one more the error is
// ErrTooManyWatchers, whatever the pattern. Port of the watch context manager.
func (b *EventBus) Watch(workerID string, eventTypes []string, pattern *string) (*Subscription, func(), error) {
	return b.watch(workerID, eventTypes, pattern, false)
}

// WatchSession is [EventBus.Watch] for whichever workers the session has: the
// subscription stays when one goes, for the events of the next, until it is removed.
func (b *EventBus) WatchSession(sessionID string, eventTypes []string, pattern *string) (*Subscription, func(), error) {
	return b.watch(sessionID, eventTypes, pattern, true)
}

func (b *EventBus) watch(workerID string, eventTypes []string, pattern *string, beyondWorker bool) (*Subscription, func(), error) {
	compiled, err := compilePattern2(pattern, b.maxPatternLength)
	var typeSet map[string]bool
	if eventTypes != nil {
		typeSet = map[string]bool{}
		for _, t := range eventTypes {
			typeSet[t] = true
		}
	}
	sub := &Subscription{
		ID:         strconv.FormatUint(b.nextID.Add(1), 16),
		WorkerID:   workerID,
		ready:      make(chan struct{}, 1),
		eventTypes: typeSet,
		pattern:    compiled,
		bus:        b,

		beyondWorker: beyondWorker,
	}
	b.mu.Lock()
	defer b.mu.Unlock()
	if len(b.subs[workerID]) >= b.maxSubscribersPerWorker {
		return nil, nil, ErrTooManyWatchers
	}
	if err != nil {
		return nil, nil, err
	}
	b.subs[workerID] = append(b.subs[workerID], sub)

	var once sync.Once
	remove := func() { once.Do(func() { b.remove(sub) }) }
	return sub, remove, nil
}

// compilePattern2 returns nil for a nil pattern (no filter), else compiles.
// Mirrors event_bus._compile_pattern's None short-circuit.
func compilePattern2(pattern *string, maxPatternLength int) (*regexp.Regexp, error) {
	if pattern == nil {
		return nil, nil
	}
	return patterns.Compile(*pattern, maxPatternLength)
}

// remove unregisters sub from the registry (idempotent). Port of _remove.
func (b *EventBus) remove(sub *Subscription) {
	b.mu.Lock()
	defer b.mu.Unlock()
	workerSubs, ok := b.subs[sub.WorkerID]
	if !ok {
		return
	}
	remaining := workerSubs[:0:0]
	for _, s := range workerSubs {
		if s.ID != sub.ID {
			remaining = append(remaining, s)
		}
	}
	if len(remaining) > 0 {
		b.subs[sub.WorkerID] = remaining
	} else {
		delete(b.subs, sub.WorkerID)
	}
}

// SubscriberCount returns the number of active subscriptions for workerID.
func (b *EventBus) SubscriberCount(workerID string) int {
	b.mu.Lock()
	defer b.mu.Unlock()
	return len(b.subs[workerID])
}
