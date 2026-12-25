//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"strconv"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// maxWebhookAnswer bounds how much of an answer is read.
const maxWebhookAnswer = 1 << 20

// SignedWebhook is an operator's endpoint that decides something for the server.
// With a Secret, what it is asked is signed, and so must its answers be: without
// that, whoever can answer in its place decides. Port of ext._GovernanceWebhook.
type SignedWebhook struct {
	URL      string
	Secret   string
	TimeoutS float64
	// Now is the wall clock that signatures are dated and judged by.
	Now    func() float64
	client *egress.WebhookClient
}

// NewSignedWebhook builds a webhook whose requests leave through guard. A nil
// guard is one with the defaults, and no timeout is two seconds.
func NewSignedWebhook(url, secret string, timeoutS float64, guard *egress.Guard) *SignedWebhook {
	if timeoutS <= 0 {
		timeoutS = 2.0
	}
	return &SignedWebhook{
		URL:      url,
		Secret:   secret,
		TimeoutS: timeoutS,
		Now:      wallClock,
		client:   guard.WebhookClient(time.Duration(timeoutS * float64(time.Second))),
	}
}

func (w *SignedWebhook) signs() bool { return w.Secret != "" }

func (w *SignedWebhook) headers(body []byte) http.Header {
	h := http.Header{"Content-Type": {"application/json"}}
	if w.signs() {
		ts := strconv.FormatFloat(w.Now(), 'f', -1, 64)
		h.Set("X-Uterm-Timestamp", ts)
		h.Set("X-Uterm-Signature", BuildWebhookSignature(w.Secret, body, ts))
	}
	return h
}

func (w *SignedWebhook) verifies(body []byte, header http.Header) bool {
	now := w.Now()
	return !w.signs() || VerifyWebhookSignature(
		w.Secret, body, header.Get("X-Uterm-Signature"), header.Get("X-Uterm-Timestamp"), DefaultMaxAgeS, &now)
}

// Ask posts body and decodes the answer into into. It reports false, which every
// caller reads as no, unless the webhook is one the egress guard allows and
// answers 200 under a signature that verifies.
func (w *SignedWebhook) Ask(ctx context.Context, body []byte, into any) bool {
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, w.URL, bytes.NewReader(body))
	if err != nil {
		return false
	}
	req.Header = w.headers(body)
	resp, err := w.client.Do(req)
	if err != nil {
		return false
	}
	defer func() { _ = resp.Body.Close() }()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, maxWebhookAnswer))
	if err != nil || resp.StatusCode != http.StatusOK || !w.verifies(raw, resp.Header) {
		return false
	}
	return json.Unmarshal(raw, into) == nil
}
