//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package client

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"time"

	ptel "github.com/provide-io/provide-telemetry/go"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// DefaultTimeout is the per-request timeout used when none is configured, in
// seconds — matching the Python HijackClient default of 20.0s.
const DefaultTimeout = 20 * time.Second

// DefaultEntityPrefix is the worker path prefix ("/worker" for provide-uterm,
// "/agent" for agent compatibility).
const DefaultEntityPrefix = "/worker"

// safeIDPattern matches a single safe URL path segment: no "/" (route forging)
// and no bare dot-segments (path traversal). Dotted ids like "session.1" are
// allowed; "." and ".." are rejected. Mirrors _ID_RE in hijack.py.
var safeIDPattern = regexp.MustCompile(`^[A-Za-z0-9._-]+$`)

// safeID returns value if it is a single safe path segment, else an error.
// Caller/LLM-supplied ids are interpolated into request paths, so an id like
// "../../api/keys" would let the URL resolve to a different server route,
// escaping the per-method authz model. Port of _safe_id in hijack.py.
func safeID(value, kind string) (string, error) {
	if value == "" || value == "." || value == ".." || !safeIDPattern.MatchString(value) {
		return "", fmt.Errorf("invalid %s: %q", kind, value)
	}
	return value, nil
}

// HijackClient is a concurrency-safe REST client for the provide-uterm hijack +
// session API. It is a port of provide.uterm.client.hijack.HijackClient and
// hits the same paths, verbs, JSON bodies, and query params so it is
// cross-compatible with the Python server.
//
// The zero value is not usable; construct one with NewHijackClient. A single
// HijackClient (and its underlying *http.Client) is safe for concurrent use by
// multiple goroutines.
type HijackClient struct {
	baseURL      string
	entityPrefix string
	timeout      time.Duration
	headers      map[string]string
	httpClient   *http.Client
}

// Option configures a HijackClient.
type Option func(*HijackClient)

// WithEntityPrefix sets the worker path prefix (default "/worker").
func WithEntityPrefix(prefix string) Option {
	return func(c *HijackClient) { c.entityPrefix = strings.TrimRight(prefix, "/") }
}

// WithTimeout sets the default per-request timeout (default 20s).
func WithTimeout(d time.Duration) Option {
	return func(c *HijackClient) { c.timeout = d }
}

// WithHeaders sets extra headers sent with every request (e.g. auth tokens).
func WithHeaders(headers map[string]string) Option {
	return func(c *HijackClient) {
		c.headers = make(map[string]string, len(headers))
		for k, v := range headers {
			c.headers[k] = v
		}
	}
}

// WithHTTPClient injects a custom *http.Client (e.g. for a test transport).
// The client's own Timeout field is left untouched; per-request deadlines are
// applied via context so per-call timeout overrides keep working.
func WithHTTPClient(hc *http.Client) Option {
	return func(c *HijackClient) { c.httpClient = hc }
}

// NewHijackClient returns a HijackClient rooted at baseURL (e.g.
// "http://localhost:8780"). A trailing slash on baseURL is stripped.
func NewHijackClient(baseURL string, opts ...Option) *HijackClient {
	c := &HijackClient{
		baseURL:      strings.TrimRight(baseURL, "/"),
		entityPrefix: DefaultEntityPrefix,
		timeout:      DefaultTimeout,
		headers:      map[string]string{},
	}
	for _, opt := range opts {
		opt(c)
	}
	if c.httpClient == nil {
		// A redirect is an answer like any other, as httpx treats it: following
		// one would send a hijack's keystrokes to whoever wrote the Location.
		c.httpClient = egress.NamedClient(nil)
	}
	return c
}

// -- path helpers ---------------------------------------------------------

// wp builds the worker path "<prefix>/<worker_id>".
func (c *HijackClient) wp(workerID string) (string, error) {
	id, err := safeID(workerID, "worker_id")
	if err != nil {
		return "", err
	}
	return c.entityPrefix + "/" + id, nil
}

// hp builds the hijack path "<prefix>/<worker_id>/hijack/<hijack_id>".
func (c *HijackClient) hp(workerID, hijackID string) (string, error) {
	wid, err := safeID(workerID, "worker_id")
	if err != nil {
		return "", err
	}
	hid, err := safeID(hijackID, "hijack_id")
	if err != nil {
		return "", err
	}
	return c.entityPrefix + "/" + wid + "/hijack/" + hid, nil
}

// sp builds the session path "/api/sessions/<session_id>".
func (c *HijackClient) sp(sessionID string) (string, error) {
	id, err := safeID(sessionID, "session_id")
	if err != nil {
		return "", err
	}
	return "/api/sessions/" + id, nil
}

// -- request core ---------------------------------------------------------

// doRequest issues an HTTP request and returns the status, 0 when there was no
// response, and the decoded body. On a non-2xx response or a transport failure the
// body is nil and the error an *APIError whose Body carries the decoded response,
// mirroring the (ok, body) contract of the Python _request helper.
func (c *HijackClient) doRequest(
	ctx context.Context,
	method, path string,
	body map[string]any,
	params url.Values,
	timeout time.Duration,
) (int, any, error) {
	logger := ptel.GetLogger(ctx, "provide.uterm.client.hijack")

	if timeout <= 0 {
		timeout = c.timeout
	}
	reqCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	fullURL, err := c.buildURL(path, params)
	if err != nil {
		return 0, nil, c.transportError(logger, method, path, err)
	}

	var reader io.Reader
	if body != nil {
		encoded, mErr := json.Marshal(body)
		if mErr != nil {
			return 0, nil, c.transportError(logger, method, path, mErr)
		}
		reader = bytes.NewReader(encoded)
	}

	req, err := http.NewRequestWithContext(reqCtx, method, fullURL, reader)
	if err != nil {
		return 0, nil, c.transportError(logger, method, path, err)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	req.Header.Set("Accept", "application/json")
	for k, v := range c.headers {
		req.Header.Set(k, v)
	}

	resp, err := c.httpClient.Do(req)
	if err != nil {
		return 0, nil, c.transportError(logger, method, path, err)
	}
	defer func() { _ = resp.Body.Close() }()

	raw, err := io.ReadAll(resp.Body)
	if err != nil {
		return 0, nil, c.transportError(logger, method, path, err)
	}

	decoded := decodeBody(raw)
	if resp.StatusCode/100 == 3 {
		// It is not followed, and where it leads is not said.
		decoded = map[string]any{"error": "redirect refused: HTTP " + strconv.Itoa(resp.StatusCode)}
	}
	if resp.StatusCode >= 200 && resp.StatusCode < 300 {
		return resp.StatusCode, decoded, nil
	}

	logger.Warn("HijackClient request failed",
		"method", method, "path", path,
		"status", resp.StatusCode, "body", sanitize(decoded))
	return resp.StatusCode, nil, &APIError{
		StatusCode: resp.StatusCode,
		Body:       decoded,
		Message:    extractError(decoded),
	}
}

// buildURL joins the base URL, path, and query params into an absolute URL.
func (c *HijackClient) buildURL(path string, params url.Values) (string, error) {
	u, err := url.Parse(c.baseURL + path)
	if err != nil {
		return "", err
	}
	if len(params) > 0 {
		u.RawQuery = params.Encode()
	}
	return u.String(), nil
}

// transportError logs and wraps a transport-level failure, matching the
// Python client's (False, {"error": str(exc)}) fallback. No error repeats the URL, which may
// hold a password.
func (c *HijackClient) transportError(logger *slog.Logger, method, path string, err error) *APIError {
	said := egress.ErrorText(err)
	logger.Warn("HijackClient request failed", "method", method, "path", path, "error", said)
	return &APIError{
		StatusCode: 0,
		Transport:  true,
		Message:    said,
		Body:       map[string]any{"error": said},
	}
}

// requestObject issues a request whose successful body is a JSON object.
func (c *HijackClient) requestObject(
	ctx context.Context,
	method, path string,
	body map[string]any,
	params url.Values,
	timeout time.Duration,
) (map[string]any, error) {
	_, v, err := c.doRequest(ctx, method, path, body, params, timeout)
	if err != nil {
		return nil, err
	}
	return object(v), nil
}

// object is the answer of an endpoint that answers an object. Another one is its data, as
// the tools show it.
func object(v any) map[string]any {
	if m, ok := v.(map[string]any); ok {
		return m
	}
	return map[string]any{"data": v}
}

// requestAny issues a request whose successful body may be any JSON value
// (used by the list/array session endpoints).
func (c *HijackClient) requestAny(
	ctx context.Context,
	method, path string,
	params url.Values,
	timeout time.Duration,
) (any, error) {
	_, v, err := c.doRequest(ctx, method, path, nil, params, timeout)
	return v, err
}

// decodeBody parses raw response bytes into a JSON value, falling back to
// {"raw": <text>} when the body is not valid JSON (matching Python's r.json()
// / {"raw": r.text} fallback).
//
// The whole body must be one JSON value. Decoding straight from a stream would
// accept a leading token and silently drop the rest: net/http's plain-text
// "404 page not found" decodes as the number 404, so text becomes a number and
// a caller cannot tell a JSON body from a non-JSON one. Python's r.json() —
// json.loads on the full text — rejects trailing bytes, and so does this.
func decodeBody(raw []byte) any {
	if !boundedjson.Within(raw, boundedjson.MaxDepth) || !json.Valid(raw) {
		return map[string]any{"raw": string(raw)}
	}
	var v any
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	// Cannot fail: json.Valid already vetted the bytes.
	_ = dec.Decode(&v)
	return v
}

// extractError renders a short error message from a decoded body: the server's
// message when the body carries one, else a compact JSON rendering.
//
// Both server envelopes are recognized: the /api routes raise
// {"detail": <msg>} (FastAPI's HTTPException shape) and the bridge REST hijack
// routes answer {"error": <msg>}. Without the "detail" arm every /api refusal
// reported the whole re-marshalled blob as its message.
func extractError(body any) string {
	if m, ok := body.(map[string]any); ok {
		if d, ok := m["detail"].(string); ok {
			return d
		}
		if e, ok := m["error"].(string); ok {
			return e
		}
	}
	// body is always a value decoded from JSON (string/bool/nil/json.Number/
	// slice/map), so it always re-marshals; on the impossible error path
	// encoded is nil and we return "".
	encoded, _ := json.Marshal(body)
	return string(encoded)
}

func (c *HijackClient) GUIScreenshot(ctx context.Context, workerID, hijackID string) (map[string]any, error) {
	path, err := c.hp(workerID, hijackID)
	if err != nil {
		return nil, err
	}
	return c.requestObject(ctx, "GET", path+"/gui/screenshot", nil, nil, 0)
}

func (c *HijackClient) GUIClick(ctx context.Context, workerID, hijackID string, x, y int, button string) (map[string]any, error) {
	path, err := c.hp(workerID, hijackID)
	if err != nil {
		return nil, err
	}
	body := map[string]any{"x": x, "y": y, "button": button}
	return c.requestObject(ctx, "POST", path+"/gui/click", body, nil, 0)
}

func (c *HijackClient) GUIType(ctx context.Context, workerID, hijackID string, text string) (map[string]any, error) {
	path, err := c.hp(workerID, hijackID)
	if err != nil {
		return nil, err
	}
	body := map[string]any{"text": text}
	return c.requestObject(ctx, "POST", path+"/gui/type", body, nil, 0)
}

func (c *HijackClient) GUIKey(ctx context.Context, workerID, hijackID string, keyName string) (map[string]any, error) {
	path, err := c.hp(workerID, hijackID)
	if err != nil {
		return nil, err
	}
	body := map[string]any{"key_name": keyName}
	return c.requestObject(ctx, "POST", path+"/gui/key", body, nil, 0)
}

func (c *HijackClient) GUIDrag(ctx context.Context, workerID, hijackID string, startX, startY, endX, endY int) (map[string]any, error) {
	path, err := c.hp(workerID, hijackID)
	if err != nil {
		return nil, err
	}
	body := map[string]any{"start_x": startX, "start_y": startY, "end_x": endX, "end_y": endY}
	return c.requestObject(ctx, "POST", path+"/gui/drag", body, nil, 0)
}
