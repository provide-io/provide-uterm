//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package client

import (
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"strings"
	"testing"
)

// TestSendCorpus replays the sends of hijackrequests_golden.json: what is asked,
// and that only keys that were typed are a success. A server with an input policy
// may take keys and hold them.
func TestSendCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/hijackrequests_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name  string
			Calls []struct {
				Method, Path string
				JSON         map[string]any
			}
			OK     bool
			Answer map[string]any
			Status int
		} `json:"calls"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	held := 0
	for _, row := range corpus.Rows {
		asked := row.Calls[0]
		if !strings.HasSuffix(asked.Path, "/send") {
			continue
		}
		fs := newFakeServer(t)
		fs.on(asked.Method, asked.Path, fakeResponse{status: row.Status, body: row.Answer})
		text := func(key string) string { value, _ := asked.JSON[key].(string); return value }
		answer, err := fs.client().Send(ctx(), "w1", "h1", SendOptions{
			Keys: text("keys"), ExpectPromptID: text("expect_prompt_id"), ExpectRegex: text("expect_regex"),
			TimeoutMS: int(asked.JSON["timeout_ms"].(float64)), PollIntervalMS: int(asked.JSON["poll_interval_ms"].(float64)),
		})
		if sent := fs.last().body; !reflect.DeepEqual(sent, asked.JSON) {
			t.Errorf("%s: asked %v, want %v", row.Name, sent, asked.JSON)
		}
		if row.OK {
			if err != nil || !reflect.DeepEqual(answer, row.Answer) {
				t.Errorf("%s: %v, %v", row.Name, answer, err)
			}
			continue
		}
		held++
		var refused *APIError
		if !errors.As(err, &refused) || answer != nil || !refused.IsHeld() || refused.StatusCode != row.Status ||
			!sameJSON(refused.Body, row.Answer) || !strings.Contains(err.Error(), row.Answer["status"].(string)) {
			t.Errorf("%s: %v, %v", row.Name, answer, err)
		}
	}
	if held == 0 {
		t.Error("the corpus holds no keys")
	}
}

// sameJSON compares what two values say: the client keeps whole numbers whole.
func sameJSON(got, want any) bool {
	a, aErr := json.Marshal(got)
	b, bErr := json.Marshal(want)
	return aErr == nil && bErr == nil && string(a) == string(b)
}

// Keys that are refused are not held: sending them again is up to the caller.
func TestARefusedSendIsNotHeld(t *testing.T) {
	fs := newFakeServer(t)
	fs.on("POST", "/worker/w1/hijack/h1/send", fakeResponse{status: 403, body: map[string]any{"error": "blocked by policy"}})
	_, err := fs.client().Send(ctx(), "w1", "h1", SendOptions{Keys: "rm x\n"})
	var refused *APIError
	if !errors.As(err, &refused) || refused.IsHeld() || !refused.IsForbidden() {
		t.Error(err)
	}
}
