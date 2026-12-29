//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"bytes"
	"context"
	"net/http"
	"strconv"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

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

// WebhookAnswer is what a webhook said.
type WebhookAnswer struct {
	Status int
	// Signed reports a body under a signature that verifies. With no secret
	// configured there is none to verify, and every body is.
	Signed bool
	Body   []byte
}

// Post posts body and returns the answer. The error is of a webhook that the
// egress guard refuses or that gave none.
func (w *SignedWebhook) Post(ctx context.Context, body []byte) (WebhookAnswer, error) {
	return w.PostOnce(ctx, body, "")
}

// PostOnce is Post with a nonce, which the webhook is to repeat in its answer:
// an answer to another request, replayed, repeats another. The caller compares
// them.
func (w *SignedWebhook) PostOnce(ctx context.Context, body []byte, nonce string) (WebhookAnswer, error) {
	req, err := w.Request(ctx, body)
	if err != nil {
		return WebhookAnswer{}, err
	}
	if nonce != "" {
		req.Header.Set("X-Uterm-Nonce", nonce)
	}
	return w.Send(req)
}

// Request is a POST of body, signed as of now, to be sent with Send.
func (w *SignedWebhook) Request(ctx context.Context, body []byte) (*http.Request, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, w.URL, bytes.NewReader(body))
	if err != nil {
		return nil, err
	}
	req.Header = w.headers(body)
	return req, nil
}

// Send sends a Request, and returns what Post does.
func (w *SignedWebhook) Send(req *http.Request) (WebhookAnswer, error) {
	answer, err := w.client.Exchange(req)
	if err != nil {
		return WebhookAnswer{}, err
	}
	return WebhookAnswer{Status: answer.Status, Signed: w.verifies(answer.Body, answer.Header), Body: answer.Body}, nil
}

// Ask posts body and decodes the answer into into. It reports false, which every
// caller reads as no, unless the webhook is one the egress guard allows and
// answers 200 under a signature that verifies.
func (w *SignedWebhook) Ask(ctx context.Context, body []byte, into any) bool {
	answer, err := w.Post(ctx, body)
	return err == nil && answer.Status == http.StatusOK && answer.Signed && boundedjson.Unmarshal(answer.Body, into) == nil
}
