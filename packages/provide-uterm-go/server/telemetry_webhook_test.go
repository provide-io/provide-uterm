//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress/inmemory"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

func telemetryWebhookAt(url string, guard *egress.Guard, logger *slog.Logger) *TelemetryWebhook {
	cfg, secret := serverconfig.DefaultServerConfig(), policySecret // pragma: allowlist secret
	cfg.Governance.TelemetryWebhookURL, cfg.Governance.TelemetryWebhookSecret = &url, &secret
	return NewTelemetryWebhook(cfg, guard, hub.NewRealClock().Wall, logger)
}

func TestNoTelemetryWebhookIsConfigured(t *testing.T) {
	cfg, blank := serverconfig.DefaultServerConfig(), ""
	for _, url := range []*string{nil, &blank} {
		cfg.Governance.TelemetryWebhookURL = url
		if NewTelemetryWebhook(cfg, nil, nil, nil) != nil {
			t.Errorf("%v gives a webhook", url)
		}
	}
}

// An event of a request that has ended is sent all the same.
func TestTelemetryWebhookIsToldWhatHappened(t *testing.T) {
	endpoint := newPolicyEndpoint(t, "")
	who := "alice"
	ended, end := context.WithCancel(context.Background())
	end()
	webhook := telemetryWebhookAt(endpoint.URL, nil, quietLogger())
	if err := webhook.Emit(ended, hub.TelemetryEvent{
		EventType: "hijack.acquired", WorkerID: "w1", Principal: &who,
		Metadata: map[string]any{"lease_s": 30}, Timestamp: 1700000000.5,
	}); err != nil {
		t.Fatal(err)
	}
	webhook.Drain()
	asked := endpoint.signedRequests()
	if len(asked) != 1 {
		t.Fatalf("told %q", asked)
	}
	want := map[string]any{
		"event_type": "hijack.acquired", "worker_id": "w1", "principal": "alice", "role": nil,
		"metadata": map[string]any{"lease_s": 30.0}, "timestamp": 1700000000.5,
	}
	if body := decode(t, []byte(asked[0])); !reflect.DeepEqual(body, want) {
		t.Errorf("told %v, want %v", body, want)
	}
}

// Nothing here is worth a session: what cannot be sent is logged and dropped,
// without the credentials a URL may hold.
func TestTelemetryThatCannotBeSent(t *testing.T) {
	gone := httptest.NewServer(nil)
	gone.Close()
	var log bytes.Buffer
	logger := slog.New(slog.NewTextHandler(&log, &slog.HandlerOptions{Level: slog.LevelDebug}))
	url := strings.Replace(gone.URL, "http://", "http://fleet:hunter2@", 1) + "/?key=hunter2" // pragma: allowlist secret
	for _, metadata := range []map[string]any{nil, {"k": func() {}}} {
		webhook := telemetryWebhookAt(url, nil, logger)
		if err := webhook.Emit(context.Background(), hub.TelemetryEvent{Metadata: metadata}); err != nil {
			t.Error(err)
		}
		webhook.Drain()
	}
	if said := log.String(); strings.Count(said, "telemetry_sink_error") != 2 || strings.Contains(said, "hunter2") {
		t.Errorf("logged %s", said)
	}
}

// slowEndpoint answers a request each time it is told to, and keeps the workers
// it was told about.
type slowEndpoint struct {
	guard   *egress.Guard
	answer  chan struct{}
	mu      sync.Mutex
	workers []string
}

func newSlowEndpoint(t *testing.T) *slowEndpoint {
	t.Helper()
	e := &slowEndpoint{answer: make(chan struct{})}
	e.guard = inmemory.Webhook(t, http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		var event struct {
			WorkerID string `json:"worker_id"`
		}
		_ = json.NewDecoder(r.Body).Decode(&event)
		e.mu.Lock()
		e.workers = append(e.workers, event.WorkerID)
		e.mu.Unlock()
		select {
		case <-e.answer:
		case <-r.Context().Done():
		}
	}))
	return e
}

func (e *slowEndpoint) told() []string {
	e.mu.Lock()
	defer e.mu.Unlock()
	return slices.Clone(e.workers)
}

// Whatever the endpoint does, nobody waits for it, and it is told of one event
// after the other. Past the most that may wait, events are lost, which is said
// once each time.
func TestTelemetryHoldsNobodyUp(t *testing.T) {
	endpoint := newSlowEndpoint(t)
	var log bytes.Buffer
	webhook := telemetryWebhookAt(inmemory.URL, endpoint.guard, slog.New(slog.NewTextHandler(&log, nil)))
	next := 0
	emit := func(times int) {
		for range times {
			_ = webhook.Emit(context.Background(), hub.TelemetryEvent{WorkerID: strconv.Itoa(next)})
			next++
		}
	}
	tells := func(count int) {
		t.Helper()
		for deadline := time.Now().Add(5 * time.Second); len(endpoint.told()) < count; time.Sleep(time.Millisecond) {
			if time.Now().After(deadline) {
				t.Fatalf("told of %d events, want %d", len(endpoint.told()), count)
			}
		}
	}
	emit(1)
	tells(1) // the first is on its way, and does not wait any more
	emit(maxQueuedEvents)
	if said := log.String(); said != "" {
		t.Errorf("logged %s", said)
	}
	emit(3)
	if said := strings.Count(log.String(), "telemetry_events_dropped"); said != 1 {
		t.Errorf("said %d times that events were lost", said)
	}
	endpoint.answer <- struct{}{}
	tells(2)
	emit(3) // one fits again
	if said := strings.Count(log.String(), "telemetry_events_dropped"); said != 2 {
		t.Errorf("said %d times that events were lost", said)
	}
	close(endpoint.answer)
	tells(maxQueuedEvents + 2)
	emit(1) // after an empty queue as before it
	webhook.Drain()
	want := []string{}
	for i := range maxQueuedEvents + 1 {
		want = append(want, strconv.Itoa(i))
	}
	want = append(want, strconv.Itoa(maxQueuedEvents+4), strconv.Itoa(next-1))
	if told := endpoint.told(); !slices.Equal(told, want) {
		t.Errorf("told of %d events, the last ones %v", len(told), told[max(0, len(told)-3):])
	}
}

// Shutting down waits for the endpoint no longer than its timeout.
func TestTelemetryIsDrainedForAWhile(t *testing.T) {
	endpoint := newSlowEndpoint(t)
	var log bytes.Buffer
	webhook := telemetryWebhookAt(inmemory.URL, endpoint.guard, slog.New(slog.NewTextHandler(&log, nil)))
	webhook.Drain() // of nothing
	webhook = telemetryWebhookAt(inmemory.URL, endpoint.guard, webhook.logger)
	webhook.webhook.TimeoutS = 0.05 // of the drain alone: the request has the two seconds
	for range 3 {
		_ = webhook.Emit(context.Background(), hub.TelemetryEvent{})
	}
	begun := time.Now()
	webhook.Drain()
	if took := time.Since(begun); took < 50*time.Millisecond || took > time.Second {
		t.Errorf("it took %v", took)
	}
	if said := log.String(); strings.Count(said, "telemetry_webhook_drain_timed_out") != 1 || len(endpoint.told()) > 1 {
		t.Errorf("told of %d, logged %s", len(endpoint.told()), said)
	}
	(*TelemetryWebhook)(nil).Drain()
}

// eventSink keeps the events that the hub emits.
type eventSink struct{ events []hub.TelemetryEvent }

func (s *eventSink) Emit(_ context.Context, event hub.TelemetryEvent) error {
	s.events = append(s.events, event)
	return nil
}

// A request that is refused, for who asks or for how often, is an event.
func TestRefusedHubRequestsAreEvents(t *testing.T) {
	sink := &eventSink{}
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			TelemetrySink: sink, RestAcquireRateLimitPerSec: 1e-9, RestSendRateLimitPerSec: 1e-9,
			Clock: deps.Clock, OnMetric: deps.Metrics.Inc, Logger: deps.Logger,
		})
	})
	ts.reg.add("w1", "owner", "public")
	ts.reg.add("mine", "owner", "private")
	const hijack = "/hijack/00000000-0000-4000-8000-000000000000/"
	for _, step := range []struct {
		method, path string
		headers      map[string]string
		times        int
		event        hub.TelemetryEvent
	}{
		{"POST", "/worker/w1/disconnect_worker", viewerHeaders(), 1, denial("w1", 403, "admin_required")},
		{"POST", "/worker/none/hijack/acquire", viewerHeaders(), 1, denial("none", 404, "unknown_session")},
		{"GET", "/worker/mine" + hijack + "snapshot", viewerHeaders(), 1, denial("mine", 403, "read_denied")},
		{"POST", "/worker/w1/input_mode", viewerHeaders(), 1, denial("w1", 403, "mutate_denied")},
		{"POST", "/worker/w1/hijack/acquire", viewerHeaders(), 1, denial("w1", 403, "mutate_denied")},
		{"POST", "/worker/w1/hijack/acquire", adminHeaders(), 60, limited("rest_acquire")},
		{"POST", "/worker/w1" + hijack + "send", adminHeaders(), 60, limited("rest_send")},
		{"POST", "/worker/w1" + hijack + "step", adminHeaders(), 60, limited("rest_step")},
	} {
		sink.events = nil
		for range step.times {
			ts.do(step.method, step.path, "{}", step.headers)
		}
		if len(sink.events) == 0 {
			t.Errorf("%s: no event", step.path)
			continue
		}
		got := sink.events[len(sink.events)-1]
		if got.Timestamp == 0 {
			t.Errorf("%s: no time", step.path)
		}
		got.Timestamp = 0
		if !reflect.DeepEqual(got, step.event) {
			t.Errorf("%s: %+v, want %+v", step.path, got, step.event)
		}
	}
}

// TestDeniedTelemetryCorpus replays reports_golden.json: the event names who was
// refused by the subject alone.
func TestDeniedTelemetryCorpus(t *testing.T) {
	var section struct {
		Cases []struct {
			Path   string
			Status int
			Event  struct {
				EventType string `json:"event_type"`
				WorkerID  string `json:"worker_id"`
				Principal string
				Role      *string
				Metadata  map[string]any
			}
		}
		Principal struct {
			SubjectID string `json:"subject_id"`
			Roles     []string
		}
	}
	decodeCorpus(t, "reports", "denied_telemetry", &section)
	if len(section.Cases) == 0 {
		t.Fatal("no rows")
	}
	sink := &eventSink{}
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{TelemetrySink: sink, Clock: deps.Clock, Logger: deps.Logger})
	})
	ts.reg.add("private", "carol", "private")
	caller := map[string]string{"X-Subject": section.Principal.SubjectID, "X-Role": section.Principal.Roles[0]}
	for _, row := range section.Cases {
		sink.events = nil
		method, path := http.MethodPost, row.Path
		if strings.HasSuffix(path, "/snapshot") {
			method = http.MethodGet
			path = strings.Replace(path, "/h1/", "/00000000-0000-4000-8000-000000000000/", 1) // the id of a lease
		}
		rec := ts.do(method, path, "{}", caller)
		status := int(row.Event.Metadata["status"].(float64))
		want := hub.TelemetryEvent{
			EventType: row.Event.EventType, WorkerID: row.Event.WorkerID, Principal: &row.Event.Principal, Role: row.Event.Role,
			Metadata: map[string]any{"status": status, "reason": row.Event.Metadata["reason"]},
		}
		if len(sink.events) != 1 || rec.Code != row.Status {
			t.Errorf("%s: %d, %d events", path, rec.Code, len(sink.events))
			continue
		}
		got := sink.events[0]
		if got.Timestamp = 0; !reflect.DeepEqual(got, want) {
			t.Errorf("%s: %+v, want %+v", path, got, want)
		}
	}
}

func denial(workerID string, status int, reason string) hub.TelemetryEvent {
	who := "view1"
	return hub.TelemetryEvent{
		EventType: "auth.denied", WorkerID: workerID, Principal: &who,
		Metadata: map[string]any{"status": status, "reason": reason},
	}
}

func limited(kind string) hub.TelemetryEvent {
	return hub.TelemetryEvent{
		EventType: "rate_limit.triggered", WorkerID: "w1",
		Metadata: map[string]any{"client_id": "192.0.2.1", "limit_type": kind},
	}
}
