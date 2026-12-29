//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package client

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"reflect"
	"strings"
	"testing"
)

// TestHijackRequestsCorpus replays hijackrequests_golden.json: what each call of the
// client asks for, and what it makes of the answer. Only keys that were typed are a
// success, for a server with an input policy may take keys and hold them, and a redirect
// is refused without saying where it leads.
func TestHijackRequestsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/hijackrequests_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name  string
			Calls []struct {
				Method, Path string
				JSON, Params map[string]any
			}
			OK             bool
			NoJSON         bool `json:"no_json"`
			Answer, Served map[string]any
			Status         int
		} `json:"calls"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		wanted := row.Calls[0]
		served := row.Served
		if served == nil {
			served = row.Answer
		}
		response := fakeResponse{status: row.Status, body: served}
		if row.Status == http.StatusNoContent { // which has no body, by the protocol
			row.Answer = map[string]any{"raw": ""}
		}
		if row.NoJSON {
			response = fakeResponse{status: row.Status, raw: "\n"}
			row.Answer = map[string]any{"raw": "\n"}
		}
		fs := newFakeServer(t)
		fs.on(wanted.Method, wanted.Path, response)
		answer, err := ask(fs.client(), wanted.Method+" "+wanted.Path, wanted.JSON, wanted.Params)
		asked := fs.last()
		if !reflect.DeepEqual(asked.body, wanted.JSON) || asked.rawQ != query(wanted.Params) {
			t.Errorf("%s: asked %v ?%s, want %v", row.Name, asked.body, asked.rawQ, wanted)
		}
		if row.OK {
			if err != nil || !sameJSON(answer, row.Answer) {
				t.Errorf("%s: %v, %v", row.Name, answer, err)
			}
			continue
		}
		held := row.Answer["status"] != nil
		var refused *APIError
		if !errors.As(err, &refused) || refused.IsHeld() != held || refused.StatusCode != row.Status ||
			!sameJSON(refused.Body, row.Answer) || held && !strings.Contains(err.Error(), row.Answer["status"].(string)) {
			t.Errorf("%s: %v, %v", row.Name, answer, err)
		}
		if strings.Contains(err.Error(), "elsewhere") {
			t.Errorf("%s: it says where to: %v", row.Name, err)
		}
	}
}

// query is what params are in an address.
func query(params map[string]any) string {
	values := url.Values{}
	for name, value := range params {
		values.Set(name, fmt.Sprint(value))
	}
	return values.Encode()
}

// ask makes the call of the client that is for this route, with these values.
func ask(c *HijackClient, route string, body, params map[string]any) (any, error) {
	text := func(key string) string { value, _ := body[key].(string); return value }
	number := func(key string) int {
		value, _ := body[key].(float64)
		if given, ok := params[key].(float64); ok {
			value = given
		}
		return int(value)
	}
	switch route {
	case "POST /worker/w1/hijack/acquire":
		return c.Acquire(ctx(), "w1", AcquireOptions{Owner: text("owner"), LeaseS: number("lease_s")})
	case "POST /worker/w1/hijack/h1/heartbeat":
		return c.Heartbeat(ctx(), "w1", "h1", number("lease_s"))
	case "POST /worker/w1/hijack/h1/send":
		answer, err := c.Send(ctx(), "w1", "h1", SendOptions{
			Keys: text("keys"), ExpectPromptID: text("expect_prompt_id"), ExpectRegex: text("expect_regex"),
			TimeoutMS: number("timeout_ms"), PollIntervalMS: number("poll_interval_ms"),
		})
		return answer, err
	case "POST /worker/w1/hijack/h1/step":
		return c.Step(ctx(), "w1", "h1")
	case "POST /worker/w1/hijack/h1/release":
		return c.Release(ctx(), "w1", "h1")
	case "GET /worker/w1/hijack/h1/snapshot":
		return c.Snapshot(ctx(), "w1", "h1", number("wait_ms"))
	case "GET /worker/w1/hijack/h1/events":
		return c.Events(ctx(), "w1", "h1", EventsOptions{AfterSeq: number("after_seq"), Limit: number("limit")})
	case "GET /worker/w1/hijack/h1/gui/screenshot":
		return c.GUIScreenshot(ctx(), "w1", "h1")
	case "POST /worker/w1/hijack/h1/gui/click":
		return c.GUIClick(ctx(), "w1", "h1", number("x"), number("y"), text("button"))
	case "POST /worker/w1/hijack/h1/gui/type":
		return c.GUIType(ctx(), "w1", "h1", text("text"))
	case "POST /worker/w1/hijack/h1/gui/key":
		return c.GUIKey(ctx(), "w1", "h1", text("key_name"))
	case "POST /worker/w1/hijack/h1/gui/drag":
		return c.GUIDrag(ctx(), "w1", "h1", number("start_x"), number("start_y"), number("end_x"), number("end_y"))
	case "POST /worker/w1/input_mode":
		return c.SetInputMode(ctx(), "w1", text("input_mode"))
	case "POST /worker/w1/disconnect_worker":
		return c.DisconnectWorker(ctx(), "w1")
	case "GET /api/health":
		return c.Health(ctx())
	case "GET /api/sessions":
		return c.ListSessions(ctx())
	case "GET /api/sessions/sess-1":
		return c.GetSession(ctx(), "sess-1")
	case "GET /api/sessions/sess-1/snapshot":
		return c.SessionSnapshot(ctx(), "sess-1")
	case "GET /api/sessions/sess-1/events":
		return c.SessionEvents(ctx(), "sess-1", number("limit"))
	case "POST /api/sessions/sess-1/mode":
		return c.SetSessionMode(ctx(), "sess-1", text("input_mode"))
	case "GET /api/previous-sessions":
		return c.ListPreviousSessions(ctx())
	case "GET /api/previous-sessions/sess-1":
		return c.GetPreviousSession(ctx(), "sess-1")
	case "PATCH /api/previous-sessions/sess-1":
		return c.UpdatePreviousSession(ctx(), "sess-1", text("owner"), text("visibility"))
	}
	return nil, errors.New("no call for " + route)
}

// An id that is not one is refused before anything is asked.
func TestPreviousSessionIDsAreChecked(t *testing.T) {
	c := newFakeServer(t).client()
	if _, err := c.GetPreviousSession(ctx(), "../keys"); err == nil {
		t.Error("it asked for a session of that name")
	}
	if _, err := c.UpdatePreviousSession(ctx(), "../keys", "o", ""); err == nil {
		t.Error("it changed a session of that name")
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
