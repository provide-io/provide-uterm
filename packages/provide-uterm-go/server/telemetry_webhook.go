//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"log/slog"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// TelemetryWebhook tells governance.telemetry_webhook_url what happens to the
// sessions. Port of ext.WebhookTelemetrySink.
type TelemetryWebhook struct {
	webhook *serverauth.SignedWebhook
	logger  *slog.Logger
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
	return &TelemetryWebhook{
		webhook: governanceWebhook(*g.TelemetryWebhookURL, g.TelemetryWebhookSecret, g.TelemetryWebhookTimeoutS, guard, now),
		logger:  logger,
	}
}

// Emit implements hub.TelemetrySink. It waits for the webhook, though not for
// longer than its timeout, and outlives the request the event is of. An event
// that cannot be sent is dropped.
func (t *TelemetryWebhook) Emit(ctx context.Context, event hub.TelemetryEvent) error {
	body, err := json.Marshal(map[string]any{
		"event_type": event.EventType,
		"worker_id":  event.WorkerID,
		"principal":  event.Principal,
		"role":       event.Role,
		"metadata":   event.Metadata,
		"timestamp":  event.Timestamp,
	})
	if err == nil {
		_, err = t.webhook.Post(context.WithoutCancel(ctx), body)
	}
	if err != nil {
		t.logger.Debug("telemetry_sink_error", "url", egress.DisplayURL(t.webhook.URL), "error", egress.ErrorText(err))
	}
	return nil
}
