//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"crypto/rand"
	"encoding/hex"
	"math"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// newHijackID returns a UUIDv4-format id (matching the ^[0-9a-f\-]{1,64}$
// path constraint), replacing the Python uuid4() lease-id source.
func newHijackID() string {
	var b [16]byte
	// crypto/rand.Read does not fail on supported platforms.
	_, _ = rand.Read(b[:])
	b[6] = (b[6] & 0x0f) | 0x40 // version 4
	b[8] = (b[8] & 0x3f) | 0x80 // variant 10
	s := hex.EncodeToString(b[:])
	return s[0:8] + "-" + s[8:12] + "-" + s[12:16] + "-" + s[16:20] + "-" + s[20:32]
}

// controlMsg builds a worker control frame ({"type":"control","action":...}).
func controlMsg(action, owner string, leaseS int, ts float64, hijackID string) map[string]any {
	m := map[string]any{
		"type":    "control",
		"action":  action,
		"owner":   owner,
		"lease_s": leaseS,
		"ts":      ts,
	}
	if hijackID != "" {
		m["hijack_id"] = hijackID
	}
	return m
}

// acquireErrorMessage maps a try_acquire error kind to its client message.
func acquireErrorMessage(kind string) string {
	switch kind {
	case "no_worker":
		return "No worker connected for this session."
	case "already_hijacked":
		return "Worker is already hijacked."
	case "open_mode":
		return "Hijack not available in open input mode."
	default:
		return kind
	}
}

// readCoordinate reads a place on a console: a whole number, which may be spelled as
// text, and 0 for anything else. Port of routes/rest_gui._int_field.
func readCoordinate(body map[string]any, key string) int {
	switch v := body[key].(type) {
	case float64:
		if v == math.Trunc(v) {
			return int(v)
		}
	case string:
		number, pointed, _ := serverconfig.ReadInt(v)
		if !pointed {
			return number
		}
	}
	return 0
}

// outputPolicyUnavailable answers a read whose output policy could not be
// asked. The unredacted screen is never the fallback.
const outputPolicyUnavailable = "output policy unavailable"

// redactedSnapshot returns snapshot as the output policy lets the caller of r
// read it, or writes the refusal and returns ok=false. A nil snapshot stays nil.
func (s *Server) redactedSnapshot(
	w http.ResponseWriter, r *http.Request, workerID string, snapshot map[string]any,
) (map[string]any, bool) {
	if snapshot == nil {
		return nil, true
	}
	redacted, err := s.deps.Hub.Router.RedactSnapshotForRecipient(
		r.Context(), workerID, snapshot, s.readerOf(r, workerID))
	if err != nil {
		s.logger.Warn("snapshot_output_policy_unavailable", "worker_id", workerID, "error", err.Error())
		detailError(w, http.StatusServiceUnavailable, outputPolicyUnavailable)
		return nil, false
	}
	return redacted, true
}
