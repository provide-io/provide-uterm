//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"encoding/base64"
	"fmt"
	"io"
	"maps"
	"net/http"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// connectionRequestHeaders are settled by the proxy for its own connections, so
// they are not passed on: the client sets the first for the target and the last
// from the body actually sent, which an interceptor may have replaced. Port of
// http_proxy's _CONNECTION_REQUEST_HEADERS.
var connectionRequestHeaders = map[string]struct{}{"host": {}, "transfer-encoding": {}, "content-length": {}}

// requestPath returns the path of a request as it was sent, with anything a
// terminal might obey percent-encoded. r.URL.Path is percent-decoded: forwarding
// it turns %3F into the start of a query, and printing it hands the terminal
// whatever %1B began. Port of http_proxy.request_path.
func requestPath(r *http.Request) string {
	path, _, _ := strings.Cut(r.RequestURI, "?")
	if !strings.HasPrefix(path, "/") {
		path = r.URL.EscapedPath() // a full URL on the request line, or no line at all
	}
	return tunnelclient.PrintableASCII(path)
}

// urlDelimiters encodes the printable characters that a URL parser would cut a
// path at or re-encode the whole path for, so that it is asked for as it stands.
var urlDelimiters = strings.NewReplacer(
	"#", "%23", `"`, "%22", "<", "%3C", ">", "%3E", `\`, "%5C", "^", "%5E", "`", "%60", "{", "%7B", "|", "%7C", "}", "%7D",
)

// forwardedResponseHeaders returns the headers of a response that are passed
// back, every line of a repeated one. The body is passed back decoded, so a
// length that counted its encoded form goes with the Content-Encoding it
// belonged to. Port of http_proxy.forwarded_response_headers.
func forwardedResponseHeaders(headers http.Header) http.Header {
	out := headers.Clone()
	if out.Get("Content-Encoding") != "" {
		out.Del("Content-Length")
	}
	out.Del("Content-Encoding")
	out.Del("Transfer-Encoding")
	return out
}

// handle is the reverse-proxy handler: it inspects, optionally intercepts, then
// forwards the request to the local target and relays the response. It is the Go
// port of inspect.py's _proxy_app.
func (s *inspectSession) handle(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	reqBody, _ := io.ReadAll(r.Body)
	method := r.Method
	path := requestPath(r)
	qs := r.URL.RawQuery
	targetURL := fmt.Sprintf("http://127.0.0.1:%d%s", s.targetPort, urlDelimiters.Replace(path))
	if qs != "" {
		targetURL += "?" + strings.ReplaceAll(qs, "#", "%23")
	}
	reqHeaders := flattenHeaders(r.Header)
	reqCT := reqHeaders["content-type"]
	rid := s.nextRID()

	urlForEvent := path
	if qs != "" {
		urlForEvent = path + "?" + qs
	}

	decision := s.gate.InspectRequest(ctx, rid, func(intercepted bool) {
		event := map[string]any{
			"type": "http_req", "id": rid, "ts": nowUnix(),
			"method": method, "url": urlForEvent, "headers": reqHeaders,
			"intercepted": intercepted,
		}
		for k, v := range tunnelclient.EncodeBody(reqBody, reqCT) {
			event[k] = v
		}
		s.sendHTTP(ctx, event)
		logLine := tunnelclient.FormatLogLine(method, path, -1, -1, len(reqBody))
		_, _ = fmt.Fprintln(s.errw, logLine)
		s.send(ctx, []byte(logLine+"\n"), tunnelclient.ChannelData)
	})

	fwdHeaders := filterHeaders(reqHeaders, connectionRequestHeaders)
	fwdBody := reqBody

	switch decision.Action {
	case "drop":
		s.writeDrop(ctx, w, rid)
		return
	case "modify":
		if decision.Headers != nil {
			fwdHeaders = decision.Headers
		}
		if decision.Body != nil {
			fwdBody = decision.Body
		}
	}

	s.forward(ctx, w, forwardReq{
		method: method, url: targetURL, path: path, rid: rid,
		headers: fwdHeaders, body: fwdBody,
	})
}

// forwardReq bundles the resolved upstream request parameters.
type forwardReq struct {
	method, url, path, rid string
	headers                map[string]string
	body                   []byte
}

// forward sends the request upstream and relays the response, emitting the
// http_res inspection event and log line when inspection is enabled.
func (s *inspectSession) forward(ctx context.Context, w http.ResponseWriter, fr forwardReq) {
	t0 := time.Now()
	req, err := http.NewRequestWithContext(ctx, fr.method, fr.url, bytes.NewReader(fr.body))
	if err != nil {
		s.writeBadGateway(w, err)
		return
	}
	for k, v := range fr.headers {
		req.Header.Set(k, v)
	}
	// Left to the client, which then decodes the body it asked for: one that came
	// back in an encoding this request named would be passed on still encoded.
	req.Header.Del("Accept-Encoding")
	upstream, err := egress.NamedClient(nil).Do(req) // a redirect is for the browser
	if err != nil {
		s.writeBadGateway(w, err)
		return
	}
	defer func() { _ = upstream.Body.Close() }()
	respBody, _ := io.ReadAll(upstream.Body)
	durationMs := float64(time.Since(t0).Microseconds()) / 1000.0

	if s.gate.InspectEnabled() {
		respHeaders := flattenHeaders(upstream.Header)
		event := map[string]any{
			"type": "http_res", "id": fr.rid, "ts": nowUnix(),
			"status": upstream.StatusCode, "status_text": statusText(upstream.StatusCode),
			"headers": respHeaders, "duration_ms": pynumber.Round(durationMs, 1),
		}
		for k, v := range tunnelclient.EncodeBody(respBody, upstream.Header.Get("Content-Type")) {
			event[k] = v
		}
		s.sendHTTP(ctx, event)
		logLine := tunnelclient.FormatLogLine(fr.method, fr.path, upstream.StatusCode, durationMs, len(respBody))
		_, _ = fmt.Fprintln(s.errw, logLine)
		s.send(ctx, []byte(logLine+"\n"), tunnelclient.ChannelData)
	}

	maps.Copy(w.Header(), forwardedResponseHeaders(upstream.Header))
	w.WriteHeader(upstream.StatusCode)
	_, _ = w.Write(respBody)
}

// writeDrop responds 502 for an intercepted-and-dropped request and emits the
// synthetic http_res "Dropped" event.
func (s *inspectSession) writeDrop(ctx context.Context, w http.ResponseWriter, rid string) {
	s.sendHTTP(ctx, map[string]any{
		"type": "http_res", "id": rid, "ts": nowUnix(),
		"status": 502, "status_text": "Dropped", "headers": map[string]any{},
		"body_size": 0, "duration_ms": 0,
	})
	w.Header().Set("Content-Type", "text/plain")
	w.WriteHeader(http.StatusBadGateway)
	_, _ = w.Write([]byte("Request dropped by interceptor"))
}

// writeBadGateway responds 502 for an upstream forwarding failure.
func (s *inspectSession) writeBadGateway(w http.ResponseWriter, err error) {
	w.Header().Set("Content-Type", "text/plain")
	w.WriteHeader(http.StatusBadGateway)
	_, _ = fmt.Fprintf(w, "Bad Gateway: %s", egress.ErrorText(err))
}

// receiveActions reads http_action / toggle messages from the tunnel and drives
// the intercept gate. It is the Go port of inspect.py's _ws_action_receiver:
// binary frames carry ChannelHTTP JSON, text frames carry bare JSON. It returns the error
// that ended the tunnel.
func (s *inspectSession) receiveActions(ctx context.Context) error {
	for {
		isText, data, err := s.client.RecvMessage(ctx)
		if err != nil {
			s.gate.CancelAll("forward")
			return err
		}
		msg, ok := decodeActionMessage(isText, data)
		if !ok {
			continue
		}
		s.dispatchAction(ctx, msg)
	}
}

// decodeActionMessage accepts the same actions as text or on the HTTP channel.
func decodeActionMessage(isText bool, data []byte) (map[string]any, bool) {
	if !isText {
		frame, err := tunnelclient.DecodeFrame(data)
		if err != nil || frame.Channel != tunnelclient.ChannelHTTP {
			return nil, false
		}
		data = frame.Payload
	}
	var msg map[string]any
	if !utf8.Valid(data) || boundedjson.Unmarshal(data, &msg) != nil {
		return nil, false
	}
	switch typeOf(msg) {
	case "http_action":
		if validDecision(msg) {
			return msg, true
		}
	case "http_intercept_toggle", "http_inspect_toggle":
		if _, ok := msg["enabled"].(bool); ok {
			return msg, true
		}
	}
	return nil, false
}

func validDecision(msg map[string]any) bool {
	if id, _ := msg["id"].(string); id == "" {
		return false
	}
	switch msg["action"] {
	case "forward", "drop":
		return true
	case "modify":
		return validHeaders(msg) && validBody(msg)
	}
	return false
}

func validHeaders(msg map[string]any) bool {
	raw, present := msg["headers"]
	if !present {
		return true
	}
	headers, ok := raw.(map[string]any)
	if !ok {
		return false
	}
	for _, value := range headers {
		if _, isString := value.(string); !isString {
			return false
		}
	}
	return true
}

func validBody(msg map[string]any) bool {
	raw, present := msg["body_b64"]
	if !present {
		return true
	}
	encoded, ok := raw.(string)
	if !ok || strings.ContainsAny(encoded, "\r\n") {
		return false
	}
	_, err := base64.StdEncoding.Strict().DecodeString(encoded)
	return err == nil
}

// dispatchAction applies one decoded action message to the gate.
func (s *inspectSession) dispatchAction(ctx context.Context, msg map[string]any) {
	switch typeOf(msg) {
	case "http_action":
		if id, ok := msg["id"].(string); ok {
			s.gate.Resolve(id, tunnelclient.ParseActionMessage(msg))
		}
	case "http_intercept_toggle":
		enabled, ok := msg["enabled"].(bool)
		if !ok {
			return
		}
		s.gate.SetEnabled(enabled)
		if !s.gate.Enabled() {
			s.gate.CancelAll("forward")
		}
		s.broadcastState(ctx)
	case "http_inspect_toggle":
		enabled, ok := msg["enabled"].(bool)
		if !ok {
			return
		}
		s.gate.SetInspectEnabled(enabled)
		if !s.gate.InspectEnabled() {
			s.gate.CancelAll("forward")
			s.gate.SetEnabled(false)
		}
		s.broadcastState(ctx)
	}
}

// flattenHeaders lowercases header keys and keeps the last value for duplicates,
// matching the ASGI-scope dict comprehension in inspect.py.
func flattenHeaders(h http.Header) map[string]string {
	out := make(map[string]string, len(h))
	for k, vals := range h {
		if len(vals) > 0 {
			out[strings.ToLower(k)] = vals[len(vals)-1]
		}
	}
	return out
}

// filterHeaders returns a copy of headers with any key present in drop removed.
func filterHeaders(headers map[string]string, drop map[string]struct{}) map[string]string {
	out := make(map[string]string, len(headers))
	for k, v := range headers {
		if _, bad := drop[strings.ToLower(k)]; bad {
			continue
		}
		out[k] = v
	}
	return out
}

func typeOf(msg map[string]any) string { t, _ := msg["type"].(string); return t }

func nowUnix() float64 { return float64(time.Now().UnixNano()) / 1e9 }

// statusText returns the reason phrase for a status code (upstream.reason_phrase
// analogue).
func statusText(code int) string { return http.StatusText(code) }
