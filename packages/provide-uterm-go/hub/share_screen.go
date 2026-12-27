//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"strings"
	"unicode/utf8"
)

const shareScreenChars = 32768

// BroadcastShare sends terminal output normally and remembers a bounded screen for
// the next viewer. Only explicit snapshots enter the snapshot event stream.
func (h *TermHub) BroadcastShare(ctx context.Context, id string, worker WorkerWS, text string, ts float64) error {
	msg := map[string]any{"type": "term", "data": text, "ts": ts}
	return h.Router.broadcastFrom(ctx, id, msg, func(BrowserConn) bool { return true }, worker)
}

func sharedScreen(before, text string) string {
	combined := before + text
	if len(combined) <= shareScreenChars {
		return combined
	}
	// Walk from the end so even a very large frame takes bounded decoding work.
	start := len(combined)
	for i := 0; i < shareScreenChars && start > 0; i++ {
		_, size := utf8.DecodeLastRuneInString(combined[:start])
		start -= size
	}
	return strings.Clone(combined[start:])
}

// clearWorker drops a temporary terminal screen on every disconnect path.
// Ordinary workers keep their last committed snapshot while offline.
func (st *WorkerTermState) clearWorker() {
	if st.IsTunnelWorker {
		st.LastSnapshot = nil
	}
	st.forgetWhoWaits()
	st.WorkerWS = nil
}
