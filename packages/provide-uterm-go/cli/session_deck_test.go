//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import "testing"

func TestDeckCreate(t *testing.T) {
	data := map[string]any{"session_id": "create", "presence": true, "auto_transfer_idle_s": float64(12), "keystroke_queue": "replay", "keystroke_replay_confirm": false}
	def, err := definitionFromPayload(data, "public")
	if err != nil || !def.Presence || def.AutoTransferIdleS != 12 || def.KeystrokeQueue != "replay" {
		t.Fatal("ignored session options", err)
	}
	for k, v := range map[string]any{"presence": "no", "auto_transfer_idle_s": 2.5, "keystroke_queue": "implicit", "keystroke_replay_confirm": 1} {
		old := data[k]
		data[k] = v
		if _, err := definitionFromPayload(data, "public"); err == nil {
			t.Errorf("accepted malformed %s", k)
		}
		data[k] = old
	}
}
