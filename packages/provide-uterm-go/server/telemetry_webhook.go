//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// maxQueuedEvents is how many events may wait to be delivered. Further ones are
// lost.
const maxQueuedEvents = 1024

// TelemetryWebhook tells governance.telemetry_webhook_url what happens to the
// sessions: one event after the other, in the order they happened, and without
// holding up whoever caused them. Port of ext.WebhookTelemetrySink.
type TelemetryWebhook struct {
	webhook *serverauth.SignedWebhook
	logger  *slog.Logger

	// stopped ends the deliveries, once shutting down has waited long enough.
	stopped context.Context
	stop    context.CancelFunc

	mu    sync.Mutex
	queue []*http.Request
	// delivered is closed when the queue is empty, and nil while it is.
	delivered chan struct{}
	// isBehind is that the last event was lost.
	isBehind bool
}

var _ hub.TelemetrySink = (*TelemetryWebhook)(nil)

// NewTelemetryWebhook is the sink cfg asks for, or nil when it asks for none.
// Its requests leave through guard.
func NewTelemetryWebhook(
	cfg *serverconfig.UtermServerConfig, guard *egress.Guard, now func() float64, logger *slog.Logger,
) *TelemetryWebhook {
	g := cfg.Governance
	if !configured(g.TelemetryWebhookURL) {
		return nil
	}
	stopped, stop := context.WithCancel(context.Background())
	return &TelemetryWebhook{
		webhook: governanceWebhook(*g.TelemetryWebhookURL, g.TelemetryWebhookSecret, g.TelemetryWebhookTimeoutS, guard, now),
		logger:  diagnostics.Protect(logger),
		stopped: stopped,
		stop:    stop,
	}
}

// Emit implements hub.TelemetrySink. It queues the event, signed as of now, and
// waits for nothing. The event outlives the request it is of; one that cannot be
// sent, or that comes when too many wait, is lost.
func (t *TelemetryWebhook) Emit(ctx context.Context, event hub.TelemetryEvent) error {
	body, err := json.Marshal(map[string]any{
		"event_type": event.EventType,
		"worker_id":  event.WorkerID,
		"principal":  event.Principal,
		"role":       event.Role,
		"metadata":   event.Metadata,
		"timestamp":  event.Timestamp,
	})
	var req *http.Request
	if err == nil {
		req, err = t.webhook.Request(context.WithoutCancel(ctx), body)
	}
	if err != nil {
		t.lost(err)
		return nil
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if len(t.queue) >= maxQueuedEvents {
		// Said once each time it falls behind, not for every event.
		if !t.isBehind {
			t.logger.Warn("telemetry_events_dropped", "reason", "webhook_is_behind")
		}
		t.isBehind = true
		return nil
	}
	t.isBehind = false
	t.queue = append(t.queue, req)
	if t.delivered == nil {
		t.delivered = make(chan struct{})
		go t.deliver(t.delivered)
	}
	return nil
}

func (t *TelemetryWebhook) lost(err error) {
	t.logger.Debug("telemetry_sink_error", "url", egress.DisplayURL(t.webhook.URL), "error", egress.ErrorText(err))
}

func (t *TelemetryWebhook) deliver(delivered chan struct{}) {
	defer close(delivered)
	for {
		t.mu.Lock()
		if len(t.queue) == 0 || t.stopped.Err() != nil {
			t.queue, t.delivered = nil, nil
			t.mu.Unlock()
			return
		}
		req := t.queue[0]
		t.queue = t.queue[1:]
		t.mu.Unlock()
		t.send(req)
	}
}

func (t *TelemetryWebhook) send(req *http.Request) {
	ctx, cancel := context.WithCancel(req.Context())
	defer cancel()
	defer context.AfterFunc(t.stopped, cancel)()
	if _, err := t.webhook.Send(req.WithContext(ctx)); err != nil {
		t.lost(err)
	}
}

// Drain waits until what was reported is delivered or lost, though not for longer
// than the webhook's timeout. What still waits then is lost. Call it when nothing
// happens any more; a nil webhook has nothing to deliver.
func (t *TelemetryWebhook) Drain() {
	if t == nil {
		return
	}
	defer t.stop()
	t.mu.Lock()
	delivered := t.delivered
	t.mu.Unlock()
	if delivered == nil {
		return
	}
	patience := time.NewTimer(time.Duration(t.webhook.TimeoutS * float64(time.Second)))
	defer patience.Stop()
	select {
	case <-delivered:
	case <-patience.C:
		t.logger.Warn("telemetry_webhook_drain_timed_out")
		t.stop()
		<-delivered
	}
}
