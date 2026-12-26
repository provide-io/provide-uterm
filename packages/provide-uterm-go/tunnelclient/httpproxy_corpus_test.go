//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package tunnelclient

import (
	"bytes"
	"encoding/base64"
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestHTTPProxyCorpus replays httpproxy_golden: what is shown of a body, and the line of a
// request.
func TestHTTPProxyCorpus(t *testing.T) {
	var corpus struct {
		MaxBytes    int      `json:"body_max_bytes"`
		BinaryTypes []string `json:"binary_types"`
		Bodies      []struct {
			Name        string
			Size        int
			ContentType string `json:"content_type"`
			Encoded     map[string]any
		}
		Logs []struct {
			Name, Method, URL string
			Status            *int
			DurationMS        *float64 `json:"duration_ms"`
			BodySize          int      `json:"body_size"`
			Line              string
		}
	}
	sharedcorpus.Read(t, "httpproxy", &corpus)
	sharedcorpus.Same(t, "body_max_bytes", bodyMaxBytes, corpus.MaxBytes)
	sharedcorpus.Same(t, "binary_types", slices.Sorted(slices.Values(binaryContentTypes)), corpus.BinaryTypes)
	for _, row := range corpus.Bodies {
		body := bytes.Repeat([]byte("x"), row.Size)
		if text, shown := row.Encoded["body_b64"].(string); shown {
			body, _ = base64.StdEncoding.DecodeString(text)
		}
		sharedcorpus.Same(t, row.Name, EncodeBody(body, row.ContentType), row.Encoded)
	}
	for _, row := range corpus.Logs {
		status, duration := -1, -1.0
		if row.Status != nil {
			status = *row.Status
		}
		if row.DurationMS != nil {
			duration = *row.DurationMS
		}
		if line := FormatLogLine(row.Method, row.URL, status, duration, row.BodySize); line != row.Line {
			t.Errorf("%s: %q, want %q", row.Name, line, row.Line)
		}
	}
}
