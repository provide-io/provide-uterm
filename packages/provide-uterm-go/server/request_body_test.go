//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/hex"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
)

// TestUnreadableBodiesCorpus replays those of requestbodies_golden.json that name what
// they are given wrong, at every route: nothing is done for them. What the routes do with
// a body that they can read is replayed in package cli, where a whole server runs.
func TestUnreadableBodiesCorpus(t *testing.T) {
	var bodies []struct {
		Name       string
		Body, Type *string
	}
	decodeCorpus(t, "requestbodies", "bodies", &bodies)
	var routes []struct {
		Method, Path string
		Statuses     []int
		Details      []*string
	}
	decodeCorpus(t, "requestbodies", "routes", &routes)
	// A server of its own hears each: there is a limit on how many hijacks are asked for.
	fresh := func() (*testServer, *strings.Replacer) {
		ts := profileServer(t)
		ts.srv.deps.Webhooks = &fakeWebhooks{}
		ts.setupWorker(t, "s1")
		if !ts.hub.Registry.AttachConsole("s1", &playedConsole{}, nil) {
			t.Fatal("not attached")
		}
		made := func(path, body, key string) string {
			id, _ := decode(t, ts.do("POST", path, body, adminHeaders()).Body.Bytes())[key].(string)
			return id
		}
		return ts, strings.NewReplacer(
			"{profile}", made("/api/profiles", `{"name": "p"}`, "profile_id"),
			"{group}", made("/api/fanout/groups", `{"name": "g", "worker_ids": ["s1"]}`, "group_id"),
			"{lease}", acquireLease(t, ts, "s1", adminHeaders()),
		)
	}
	for _, route := range routes {
		if slices.ContainsFunc([]string{"/api/graphical-targets", "/api/keys", "/api/previous-sessions"},
			func(prefix string) bool { return strings.HasPrefix(route.Path, prefix) }) {
			continue // which this server does not have
		}
		for i, body := range bodies {
			if route.Statuses[i] < 400 || route.Statuses[i] == 404 || body.Name == "an empty object" {
				continue
			}
			ts, places := fresh()
			sent := []byte(`{"a": 1}`) // of a type that is no JSON
			if body.Body == nil {
				sent = nil
			} else if *body.Body != "@good" {
				sent, _ = hex.DecodeString(*body.Body)
			}
			r := httptest.NewRequest(route.Method, places.Replace(route.Path), strings.NewReader(string(sent)))
			for name, value := range adminHeaders() {
				r.Header.Set(name, value)
			}
			if body.Type != nil {
				r.Header.Set("Content-Type", *body.Type)
			}
			answer := httptest.NewRecorder()
			ts.srv.Handler().ServeHTTP(answer, r)
			said := decode(t, answer.Body.Bytes())
			if answer.Code != route.Statuses[i] ||
				route.Details[i] != nil && said["detail"] != *route.Details[i] && said["error"] != *route.Details[i] {
				t.Errorf("%s %s, %s: %d %s, want %d", route.Method, route.Path, body.Name,
					answer.Code, answer.Body, route.Statuses[i])
			}
		}
	}
	ts, places := fresh()
	for path, refused := range map[string][]string{
		"/worker/s1/hijack/{lease}/send": {
			`{}`, `{"keys": null}`, `{"keys": 7}`, `{"keys": "x", "timeout_ms": 99}`, `{"keys": "x", "poll_interval_ms": 5001}`,
			`{"keys": "x", "expect_prompt_id": 7}`, `{"keys": "x", "expect_regex": "` + strings.Repeat("x", 201) + `"}`,
		},
		"/worker/s1/hijack/{lease}/heartbeat": {`{"lease_s": 0}`, `{"lease_s": 14401}`, `{"lease_s": null}`, `{"lease_s": 1.5}`},
		"/worker/s1/hijack/acquire":           {`{"owner": ""}`, `{"owner": null}`, `{"lease_s": "soon"}`},
		"/api/fanout/groups":                  {`{"worker_ids": ["s1"]}`, `{"worker_ids": ["s1"], "name": ""}`, `{"name": "g"}`},
		"/api/fanout/groups/{group}/send":     {`{}`},
		"/api/fanout/groups/{group}/grants":   {`{}`, `{"grantee": ""}`},
		"/api/sessions/s1/annotate":           {`{}`, `{"label": " "}`},
	} {
		for _, body := range refused {
			if rec := ts.do("POST", places.Replace(path), body, adminHeaders()); rec.Code != 422 {
				t.Errorf("%s of %.60s: %d %s", path, body, rec.Code, rec.Body)
			}
		}
	}
}
