//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package inmemory

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

func TestWebhook(t *testing.T) {
	var guard *egress.Guard
	t.Run("answers while its test runs", func(t *testing.T) {
		guard = Webhook(t, http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { _, _ = io.WriteString(w, "yes") }))
		for range 3 {
			req, err := http.NewRequest(http.MethodPost, URL, nil)
			if err != nil {
				t.Fatal(err)
			}
			if got, err := guard.WebhookClient(time.Second).Exchange(req); err != nil || string(got.Body) != "yes" {
				t.Errorf("%s %v", got.Body, err)
			}
		}
	})
	if _, err := guard.Dial(t.Context(), "", ""); !errors.Is(err, net.ErrClosed) {
		t.Errorf("after its test: %v", err)
	}
	gone, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := (&pipes{}).dial(gone, "", ""); !errors.Is(err, context.Canceled) {
		t.Errorf("nobody waits: %v", err)
	}
	if (&pipes{}).Addr().Network() != "tcp" {
		t.Error("it has no address")
	}
}
