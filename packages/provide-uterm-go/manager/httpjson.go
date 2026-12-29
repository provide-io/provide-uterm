//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/webserver"
)

// getLogger returns a namespaced logger, matching the Python get_logger(name).
func getLogger(name string) *slog.Logger {
	return diagnostics.GetLogger(context.Background(), name)
}

// writeJSON is [webserver.WriteJSON], under the name that every route here uses.
func writeJSON(w http.ResponseWriter, status int, v any) { webserver.WriteJSON(w, status, v) }

// jsonError writes the {"error": msg} envelope used by the manager routes'
// JSONResponse({"error": ...}, status_code=...).
func jsonError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]any{"error": msg})
}

// detailError writes {"detail": msg}, which is what the reference's framework refuses with
// before any route runs. The routes' own refusals are [jsonError]'s.
func detailError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]any{"detail": msg})
}

// decodeJSONMap decodes the request body into a map. A missing/empty body
// yields (nil-safe empty map, true); a malformed body yields (nil, false).
func decodeJSONMap(r *http.Request) (map[string]any, bool) {
	if r.Body == nil {
		return map[string]any{}, true
	}
	raw, err := io.ReadAll(r.Body)
	if err != nil || !boundedjson.Within(raw, boundedjson.MaxDepth) {
		return nil, false
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	var m map[string]any
	if err := dec.Decode(&m); err != nil {
		if err.Error() == "EOF" {
			return map[string]any{}, true
		}
		return nil, false
	}
	if m == nil {
		m = map[string]any{}
	}
	return m, true
}
