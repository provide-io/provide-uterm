//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"reflect"
	"slices"
	"testing"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
)

// framed is a WebSocket of the server's that is read frame by frame.
type framed struct {
	*testing.T
	conn    *websocket.Conn
	decoder *controlchannel.Decoder
	frames  []document
}

func frame(t *testing.T, conn *websocket.Conn) *framed {
	return &framed{T: t, conn: conn, decoder: controlchannel.NewDecoder(controlchannel.DecoderOptions{})}
}

func (f *framed) send(message document) {
	f.Helper()
	text, err := controlchannel.EncodeControlFrame(message)
	if err != nil {
		f.Fatal(err)
	}
	if err := f.conn.Write(context.Background(), websocket.MessageText, []byte(text)); err != nil {
		f.Fatal(err)
	}
}

// until returns the frames there were up to the one that is last.
func (f *framed) until(last func(document) bool) []document {
	f.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	defer cancel()
	for {
		if i := slices.IndexFunc(f.frames, last); i >= 0 {
			before := f.frames[:i]
			f.frames = f.frames[i+1:]
			return before
		}
		_, text, err := f.conn.Read(ctx)
		if err != nil {
			f.Fatal(err)
		}
		chunks, err := f.decoder.Feed(string(text))
		if err != nil {
			f.Fatal(err)
		}
		for _, chunk := range chunks {
			if control, is := chunk.(controlchannel.ControlChunk); is {
				f.frames = append(f.frames, control.Control)
			}
		}
	}
}

// resumeStep is one step of a scenario, and what came of it at the reference.
type resumeStep struct {
	Do, Browser, Role, Session string
	Token                      any
	TokenOf                    string `json:"token_of"`
	Answer                     document
	Worker                     []string
}

// resumed is a server that a scenario is played against.
type resumed struct {
	*provenServer
	mode     string
	worker   *framed
	browsers map[string]*framed
	tokens   map[string]string
	markers  int
}

func (r *resumed) connectWorker() {
	r.Helper()
	conn := r.provenServer.worker("s1")
	conn.SetReadLimit(-1)
	r.worker = frame(r.T, conn)
	r.worker.send(document{"type": "worker_hello", "input_mode": r.mode})
	// Its screen is there once it is the worker, and no longer the one before it.
	r.markers++
	screen := fmt.Sprintf("screen %d", r.markers)
	r.worker.send(document{"type": "snapshot", "screen": screen})
	if !r.eventually(func() bool {
		shown, _ := r.hub.GetLastSnapshot(context.Background(), "s1", nil)
		return shown["screen"] == screen
	}) {
		r.Fatal("the worker's screen is not shown")
	}
}

// told is what the worker was told to do, and waits for the fewest there have to be.
func (r *resumed) told(fewest int) []string {
	r.Helper()
	actions := []string{}
	r.eventually(func() bool {
		r.markers++
		marker := fmt.Sprintf("marker %d", r.markers)
		if sent, err := r.hub.SendWorker(context.Background(), "s1", document{"type": "control", "action": marker}); err != nil || !sent {
			r.Fatalf("sent %t: %v", sent, err)
		}
		for _, one := range r.worker.until(func(one document) bool { return one["action"] == marker }) {
			if one["type"] == "control" {
				actions = append(actions, one["action"].(string))
			}
		}
		return len(actions) >= fewest
	})
	return actions
}

// hello is what browser was last greeted with since it was last asked, if it was.
func (r *resumed) hello(browser string) document {
	r.Helper()
	r.browsers[browser].send(document{"type": "ping"})
	for _, one := range r.browsers[browser].until(func(one document) bool { return one["type"] == "pong" }) {
		if one["type"] == "hello" {
			r.tokens[browser] = one["resume_token"].(string)
			return document{"role": one["role"], "can_hijack": one["can_hijack"],
				"hijacked": one["hijacked"], "hijacked_by_me": one["hijacked_by_me"]}
		}
	}
	return nil
}

func (r *resumed) take(step resumeStep) (answer document) {
	r.Helper()
	switch step.Do {
	case "connect":
		session := step.Session
		if session == "" {
			session = "s1"
		}
		conn, status := r.dial("/ws/browser/"+session+"/term", ask{claims: document{"sub": step.Browser, "roles": step.Role}}.headers())
		if conn == nil {
			r.Fatalf("%s was not let in: %d", step.Browser, status)
		}
		conn.SetReadLimit(-1)
		r.browsers[step.Browser] = frame(r.T, conn)
		if r.hello(step.Browser) == nil {
			r.Fatalf("%s was not greeted", step.Browser)
		}
	case "leave":
		there := r.hub.BrowserCountTotal(context.Background())
		_ = r.browsers[step.Browser].conn.Close(websocket.StatusNormalClosure, "")
		r.eventually(func() bool { return r.hub.BrowserCountTotal(context.Background()) < there })
	case "recreate":
		deleted := r.do(ask{method: http.MethodDelete, path: sessionsPath + "/s1"})
		created := r.do(ask{path: sessionsPath, body: resumable("s1", r.mode)})
		if deleted.status != http.StatusOK || created.status != http.StatusOK {
			r.Fatalf("%+v, %+v", deleted, created)
		}
		r.connectWorker()
	case "resume":
		token := step.Token
		if step.TokenOf != "" {
			token = r.tokens[step.TokenOf]
		}
		r.browsers[step.Browser].send(document{"type": "resume", "token": token})
		return r.hello(step.Browser)
	default:
		r.browsers[step.Browser].send(document{"type": map[string]string{"hijack": "hijack_request", "release": "hijack_release"}[step.Do]})
		r.hello(step.Browser) // it has been answered
	}
	return nil
}

func resumable(id, mode string) document {
	return document{"session_id": id, "connector_type": "shell", "auto_start": false, "input_mode": mode}
}

// TestResumeRightsCorpus replays resumerights_golden.json, recorded from the
// reference by packages/provide-uterm-ts/testdata/gen_resumerights_golden.py: what a
// resume token gives whoever presents it.
func TestResumeRightsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/resumerights_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Scenarios []struct {
			Name  string
			Mode  string `json:"input_mode"`
			Steps []resumeStep
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Scenarios) == 0 {
		t.Fatalf("%d scenarios, %v", len(corpus.Scenarios), err)
	}
	for _, scenario := range corpus.Scenarios {
		t.Run(scenario.Name, func(t *testing.T) {
			t.Parallel()
			proof{ask: func(s *provenServer) any {
				r := &resumed{provenServer: s, mode: scenario.Mode, browsers: map[string]*framed{}, tokens: map[string]string{}}
				r.connectWorker()
				for i, step := range scenario.Steps {
					answer := r.take(step)
					if told := r.told(len(step.Worker)); !reflect.DeepEqual(answer, step.Answer) || !reflect.DeepEqual(told, step.Worker) {
						t.Errorf("step %d, %s of %s: %v and the worker is told %v, want %v and %v",
							i+1, step.Do, step.Browser, answer, told, step.Answer, step.Worker)
					}
				}
				return nil
			}}.answer(t, document{"sessions": []any{resumable("s1", scenario.Mode), resumable("s2", "open")}})
		})
	}
}
