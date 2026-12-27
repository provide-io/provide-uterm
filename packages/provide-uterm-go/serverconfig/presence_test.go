//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"encoding/json"
	"testing"
)

func TestPresenceReplayConsent(t *testing.T) {
	for _, confirm := range []any{nil, false, true} {
		data := map[string]any{"session_id": "walk", "presence": true, "auto_transfer_idle_s": 45, "keystroke_queue": "replay"}
		if confirm != nil {
			data["keystroke_replay_confirm"] = confirm
		}
		session, err := sessionFromMapping(data, "sessions.0")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := session.ConnectorConfig["keystroke_replay_confirm"]; ok {
			t.Fatal("session setting leaked to connector")
		}
		b, err := json.Marshal(session)
		if err != nil {
			t.Fatal(err)
		}
		var got map[string]any
		if err := json.Unmarshal(b, &got); err != nil {
			t.Fatal(err)
		}
		if got["keystroke_replay_confirm"] != (confirm != false) {
			t.Error("unexpected replay setting")
		}
	}
}
