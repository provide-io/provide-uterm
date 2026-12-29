//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"reflect"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// joinedStep is a step of joinedscreen_golden and what came of it; its generator says
// what each is.
type joinedStep struct {
	Joins, Hijacks, Leaves, Output, Screen string
	Answers                                any
	WorkerAgain                            bool `json:"worker_again"`
	Seconds                                float64

	Asked, Events int
	Last          string
	Shown         map[string][][]string
}

// handClock is a clock that is moved by hand.
type handClock struct {
	hub.Clock
	mu  sync.Mutex
	now float64
}

func (c *handClock) Monotonic() float64 {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.now
}

// A browser can still be setting up its rate limiters when the next step runs.
func (c *handClock) advance(seconds float64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.now += seconds
}

// joinedScene is a session whose worker has shown its screen to everybody once.
type joinedScene struct {
	*leaseScene
	clock     *handClock
	worker    *leasePeer
	browsers  map[string]*leasePeer
	questions []string
	marks     int
}

func newJoinedScene(t *testing.T, first string) *joinedScene {
	j := &joinedScene{browsers: map[string]*leasePeer{}, clock: &handClock{now: 1000}}
	j.leaseScene = &leaseScene{t: t, ctx: t.Context()}
	j.testServer = newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		j.clock.Clock = deps.Clock
		deps.Clock = j.clock
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: j.clock, Logger: deps.Logger, AllowWorkersWithoutToken: true})
	})
	j.reg.add("s1", "root", "private")
	base, stop := wsServer(t, j.testServer)
	t.Cleanup(stop)
	j.url = base
	j.worker = j.connect("/ws/worker/s1/term")
	j.worker.until([]any{"frame", "snapshot_req", nil})
	j.worker.says(map[string]any{"type": "snapshot", "screen": first})
	j.mark()
	return j
}

// soFar is what the worker says last in a step.
const soFar = "so far"

// mark returns once the server has done all that the worker said.
func (j *joinedScene) mark() {
	j.t.Helper()
	j.worker.types(soFar)
	j.marks++
	waitFor(j.t, func() bool { return j.events(soFar) == j.marks }, "the worker's words")
}

// events counts the outputs that are said, or all events that show something if that is
// "".
func (j *joinedScene) events(said string) (n int) {
	for _, event := range j.hub.GetRecentEvents(j.ctx, "s1", 100) {
		data, _ := event["data"].(map[string]any)
		shows := event["type"] == "term" || event["type"] == "snapshot"
		if shows && (said == "" || data["data"] == said) {
			n++
		}
	}
	return n
}

// shown is what a browser was sent of screens and output, up to the mark.
func (j *joinedScene) shown(browser *leasePeer) (shown [][]string) {
	j.t.Helper()
	for {
		kind, raw, err := browser.conn.Read(j.ctx)
		if err != nil {
			j.t.Fatal(err)
		}
		browser.whole = nil
		for _, item := range browser.items(kind, raw) {
			switch {
			case item[0] == "text" && item[1] == soFar:
				return shown
			case item[0] == "text":
				shown = append(shown, []string{"term", item[1].(string)})
			case item[1] == "snapshot":
				shown = append(shown, []string{"snapshot", browser.whole[0]["screen"].(string)})
			}
		}
		for _, frame := range browser.whole {
			if _, named := frame["req_id"]; named {
				j.t.Errorf("a browser was sent %v", frame)
			}
		}
	}
}

// asked is how often the worker was asked for somebody since the last time.
func (j *joinedScene) asked() int {
	j.t.Helper()
	before := len(j.questions)
	j.worker.whole = nil
	j.worker.got()
	for _, frame := range j.worker.whole {
		if id, _ := frame["req_id"].(string); strings.HasPrefix(id, "join:") {
			if frame["type"] != "snapshot_req" || slices.Contains(j.questions, id) {
				j.t.Errorf("asked %v after %v", frame, j.questions)
			}
			j.questions = append(j.questions, id)
		}
	}
	return len(j.questions) - before
}

func (j *joinedScene) do(step joinedStep) {
	j.t.Helper()
	switch {
	case step.Joins != "":
		j.browsers[step.Joins] = j.connect("/ws/browser/s1/term")
		j.browsers[step.Joins].until([]any{"frame", "hello", nil})
	case step.Hijacks != "":
		j.browsers[step.Hijacks].says(map[string]any{"type": "hijack_request"})
		j.worker.until([]any{"frame", "control", "pause"})
	case step.Leaves != "":
		_ = j.browsers[step.Leaves].conn.CloseNow()
		delete(j.browsers, step.Leaves)
		waitFor(j.t, func() bool { return j.hub.BrowserCount(j.ctx, "s1") == len(j.browsers) }, "it to be gone")
	case step.Output != "":
		j.worker.types(step.Output)
	case step.Screen != "":
		frame := map[string]any{"type": "snapshot", "screen": step.Screen}
		if step.Answers != nil {
			frame["req_id"] = step.Answers
		}
		if number, is := step.Answers.(float64); is {
			frame["req_id"] = j.questions[int(number)]
		}
		j.worker.says(frame)
	case step.WorkerAgain:
		j.worker = j.connect("/ws/worker/s1/term")
		j.worker.until([]any{"frame", "snapshot_req", nil})
	default:
		j.clock.advance(step.Seconds)
	}
}

// TestJoinedScreenCorpus replays joinedscreen_golden: whoever joins is shown the present
// screen, and nobody else notices.
func TestJoinedScreenCorpus(t *testing.T) {
	var first string
	decodeCorpus(t, "joinedscreen", "first", &first)
	var scenarios []struct {
		Name  string
		Steps []joinedStep
	}
	decodeCorpus(t, "joinedscreen", "scenarios", &scenarios)
	if len(scenarios) < 10 {
		t.Fatalf("%d scenarios", len(scenarios))
	}
	for _, scenario := range scenarios {
		t.Run(scenario.Name, func(t *testing.T) {
			j := newJoinedScene(t, first)
			for i, step := range scenario.Steps {
				j.do(step)
				j.mark()
				shown := map[string][][]string{}
				for name, browser := range j.browsers {
					if frames := j.shown(browser); frames != nil {
						shown[name] = frames
					}
				}
				if !reflect.DeepEqual(shown, step.Shown) {
					t.Errorf("step %d shows %v, want %v", i, shown, step.Shown)
				}
				last, err := j.hub.GetLastSnapshot(j.ctx, "s1", nil)
				if err != nil || last["screen"] != step.Last {
					t.Errorf("step %d keeps %v (%v), want %s", i, last, err, step.Last)
				}
				if asked, events := j.asked(), j.events("")-j.marks; asked != step.Asked || events != step.Events {
					t.Errorf("step %d: asked %d times, %d events, want %d and %d", i, asked, events, step.Asked, step.Events)
				}
			}
		})
	}
}
