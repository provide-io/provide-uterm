//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"bytes"
	"context"
	"crypto/hmac"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

// WebhookIDPOptions configures a WebhookIdentityProvider; zero values take the
// auth_webhook.WebhookIdentityProvider.__init__ defaults.
type WebhookIDPOptions struct {
	Secret                string
	TimeoutS              float64
	RequireSignedResponse *bool // nil = default true
	ForwardHeaders        Set
	ForwardCookies        Set
	RequireResponseNonce  bool
	// Guard rules on where the request goes. Nil is one with the defaults.
	Guard *egress.Guard
	// AuditHook, when set, receives the structured failure audit event
	// (action, detail) mirroring audit_event("auth.webhook_idp_failure", ...).
	AuditHook func(action string, detail map[string]any)
}

// WebhookIdentityProvider ports auth_webhook.WebhookIdentityProvider — an
// IdentityProvider that delegates resolution to an external signed webhook.
type WebhookIdentityProvider struct {
	URL                   string
	Secret                string
	TimeoutS              float64
	RequireSignedResponse bool
	ForwardHeaders        Set
	ForwardCookies        Set
	RequireResponseNonce  bool

	replay    *boundedReplayCache
	client    *egress.WebhookClient
	now       func() float64
	nonceGen  func() string
	auditHook func(action string, detail map[string]any)
	logger    *slog.Logger
}

// NewWebhookIdentityProvider ports the __init__.
func NewWebhookIdentityProvider(url string, opts WebhookIDPOptions) *WebhookIdentityProvider {
	requireSigned := true
	if opts.RequireSignedResponse != nil {
		requireSigned = *opts.RequireSignedResponse
	}
	timeout := opts.TimeoutS
	if timeout == 0 {
		timeout = 2.0
	}
	forwardHeaders := opts.ForwardHeaders
	if forwardHeaders == nil {
		forwardHeaders = NewSet()
	}
	forwardCookies := opts.ForwardCookies
	if forwardCookies == nil {
		forwardCookies = NewSet()
	}
	return &WebhookIdentityProvider{
		URL:                   url,
		Secret:                opts.Secret,
		TimeoutS:              timeout,
		RequireSignedResponse: requireSigned,
		ForwardHeaders:        forwardHeaders,
		ForwardCookies:        forwardCookies,
		RequireResponseNonce:  opts.RequireResponseNonce,
		// A signature is good from one maximum age before its timestamp until one
		// after, so that long after it was first seen, too.
		replay:    newBoundedReplayCache(2*DefaultMaxAgeS, replayCacheMaxEntries),
		client:    opts.Guard.WebhookClient(time.Duration(timeout * float64(time.Second))),
		now:       wallClock,
		nonceGen:  func() string { return tokenURLSafe(16) },
		auditHook: opts.AuditHook,
		logger:    diagnostics.GetLogger(context.Background(), "provide.uterm.server.auth_webhook"),
	}
}

type webhookRequestPayload struct {
	Headers map[string]string `json:"headers"`
	Cookies map[string]string `json:"cookies"`
	Action  string            `json:"action"`
	Nonce   string            `json:"nonce"`
}

// Authenticate ports resolve_principal: delegate identity resolution to the
// external webhook, verifying the response signature, replay window, and nonce
// binding. Whoever it does not vouch for is nobody, also when it fails.
func (w *WebhookIdentityProvider) Authenticate(ctx context.Context, req *Request) (*Principal, error) {
	principal, err := w.resolve(ctx, req)
	if err == nil {
		return principal, nil
	}
	shown, said := egress.DisplayURL(w.URL), egress.ErrorText(err)
	w.logger.Warn("webhook_auth_failed", "url", shown, "error", said)
	if w.auditHook != nil {
		w.auditHook("auth.webhook_idp_failure", map[string]any{"url": shown, "error": said})
	}
	return nil, nil
}

func (w *WebhookIdentityProvider) resolve(ctx context.Context, req *Request) (*Principal, error) {
	// Under their names in lower case, as the reference sends them: that is where
	// an identity provider looks.
	headers := map[string]string{}
	for name, value := range req.Headers {
		if name = strings.ToLower(name); w.ForwardHeaders.Has(name) {
			headers[name] = value
		}
	}
	cookies := filterMap(req.Cookies, func(k string) bool { return w.ForwardCookies.Has(k) })

	nonce := w.nonceGen()
	// String maps and strings only: json.Marshal cannot fail.
	body, _ := json.Marshal(webhookRequestPayload{
		Headers: headers, Cookies: cookies, Action: "resolve_principal", Nonce: nonce,
	})

	reqHeaders := map[string]string{"Content-Type": "application/json", "X-Uterm-Nonce": nonce}
	if w.Secret != "" {
		ts := strconv.FormatFloat(w.now(), 'f', -1, 64)
		reqHeaders["X-Uterm-Timestamp"] = ts
		reqHeaders["X-Uterm-Signature"] = BuildWebhookSignature(w.Secret, body, ts)
	}

	respBody, respHeaders, err := w.post(ctx, body, reqHeaders)
	if err != nil {
		return nil, err
	}

	data, err := w.verifyResponse(respBody, respHeaders, nonce)
	if err != nil {
		return nil, err
	}
	return principalFromResponse(data)
}

func (w *WebhookIdentityProvider) post(ctx context.Context, body []byte, headers map[string]string) ([]byte, http.Header, error) {
	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, w.URL, bytes.NewReader(body))
	if err != nil {
		return nil, nil, err
	}
	for k, v := range headers {
		httpReq.Header.Set(k, v)
	}
	answer, err := w.client.Exchange(httpReq)
	if err != nil {
		return nil, nil, err
	}
	if answer.Status/100 != 2 { // a redirect too: nobody has checked where it leads
		return nil, nil, fmt.Errorf("webhook IdP returned status %d", answer.Status)
	}
	return answer.Body, answer.Header, nil
}

// verifyResponse ports the response-signature, replay, and nonce-binding checks,
// returning the decoded response document on success.
func (w *WebhookIdentityProvider) verifyResponse(
	respBody []byte, respHeaders http.Header, nonce string,
) (map[string]any, error) {
	now := w.now()
	if w.RequireSignedResponse {
		signature := respHeaders.Get("X-Uterm-Signature")
		if !VerifyWebhookSignature(w.Secret, respBody, signature, respHeaders.Get("X-Uterm-Timestamp"), DefaultMaxAgeS, &now) {
			return nil, errors.New("webhook IdP response signature verification failed")
		}
		// By the digest, not the header's text, which can spell one in many ways.
		if w.replay.seenOrRecord(signatureDigest(signature), now) {
			return nil, errors.New("webhook IdP response replay detected")
		}
	}

	var data map[string]any
	if err := boundedjson.Unmarshal(respBody, &data); err != nil {
		return nil, err
	}
	echoed, present := data["nonce"]
	if w.RequireResponseNonce {
		if !present || echoed == nil || !hmac.Equal([]byte(asStr(echoed)), []byte(nonce)) {
			return nil, errors.New("webhook IdP response nonce missing or mismatched")
		}
	} else if present && echoed != nil && !hmac.Equal([]byte(asStr(echoed)), []byte(nonce)) {
		return nil, errors.New("webhook IdP response nonce mismatched")
	}
	return data, nil
}

// principalFromResponse is who the answer says it is. What is not as described is
// refused, not guessed at: a list of scopes that went missing would be a grant
// nobody meant. Port of _principal_in.
func principalFromResponse(data map[string]any) (*Principal, error) {
	subject, ok := data["subject_id"].(string)
	if !ok || strings.TrimSpace(subject) == "" {
		return nil, errors.New("webhook IdP response subject_id must be a name")
	}
	claims, ok := valueOr(data, "claims", map[string]any{}).(map[string]any)
	if !ok {
		return nil, errors.New("webhook IdP response claims must be an object")
	}
	var displayName *string
	if said := data["display_name"]; said != nil {
		name, ok := said.(string)
		if !ok {
			return nil, errors.New("webhook IdP response display_name must be a string")
		}
		displayName = &name
	}
	var tenant *string
	if said := data["tenant_id"]; said != nil {
		id, _ := said.(string)
		if tenant = identity.CanonicalTenant(id); tenant == nil || *tenant != id {
			return nil, errors.New("webhook IdP response tenant_id must be the id of a tenant")
		}
	}
	roles, err := stringsIn(data, "roles", defaultRole)
	if err != nil {
		return nil, err
	}
	scopes, err := stringsIn(data, "scopes")
	if err != nil {
		return nil, err
	}
	return &Principal{
		SubjectID:   subject,
		TenantID:    tenant,
		Roles:       FilterKnownRoles(roles), // another role is no grant
		Scopes:      NewSet(scopes...),
		Claims:      claims,
		DisplayName: displayName,
	}, nil
}

// valueOr is what data says of name, or absent if it does not name it at all.
func valueOr(data map[string]any, name string, absent any) any {
	if value, there := data[name]; there {
		return value
	}
	return absent
}

// stringsIn is the list of strings that data has as name, or absent.
func stringsIn(data map[string]any, name string, absent ...string) ([]string, error) {
	value, there := data[name]
	if !there {
		return absent, nil
	}
	items, isList := value.([]any)
	out := make([]string, 0, len(items))
	for _, item := range items {
		if text, isText := item.(string); isText {
			out = append(out, text)
		}
	}
	if !isList || len(out) != len(items) {
		return nil, fmt.Errorf("webhook IdP response %s must be a list of strings", name)
	}
	return out, nil
}

func filterMap(m map[string]string, keep func(string) bool) map[string]string {
	out := map[string]string{}
	for k, v := range m {
		if keep(k) {
			out[k] = v
		}
	}
	return out
}
