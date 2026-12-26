//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"slices"
	"strings"
	"testing"
	"time"
)

type webOf map[string]string

func (w webOf) RoundTrip(req *http.Request) (*http.Response, error) {
	return &http.Response{
		StatusCode: http.StatusOK, ProtoMajor: 1, ProtoMinor: 1, Header: http.Header{},
		Body: io.NopCloser(strings.NewReader(w[req.URL.String()])), Request: req,
	}, nil
}

func terminalText(frames []Frame) []string {
	texts := []string{}
	for _, frame := range frames {
		if frame["type"] == "term" {
			texts = append(texts, frame["data"].(string))
		}
	}
	return texts
}

// TestAnimationCorpus replays ushellanimation_golden: how an animation ends.
func TestAnimationCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/ushellanimation_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Prompt string
		FPS    int
		Pages  webOf
		Rows   []struct {
			Name  string
			Steps []struct {
				Type, Wrote         string
				Watch               int
				Hold, Release, Rest bool
				Saw                 []string
			}
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 || corpus.Prompt != Prompt {
		t.Fatalf("%v, %d rows, prompt %q", err, len(corpus.Rows), corpus.Prompt)
	}
	inFrames := func(n int) time.Duration { return time.Duration(n) * time.Second / time.Duration(corpus.FPS) }
	for _, row := range corpus.Rows {
		t.Run(row.Name, func(t *testing.T) {
			t.Parallel()
			ready := make(chan struct{}, 1)
			shell := NewUshellConnector("s1", ConnectorConfig{Web: corpus.Pages, Ready: func() {
				select {
				case ready <- struct{}{}:
				default:
				}
			}})
			shell.Start()
			defer shell.Stop()
			shell.PollMessages()
			for i, step := range row.Steps {
				saw := []string{}
				switch {
				case step.Type != "":
					if wrote := strings.Join(terminalText(shell.HandleInput(t.Context(), step.Type)), ""); wrote != step.Wrote {
						t.Errorf("step %d: wrote %q, want %q", i, wrote, step.Wrote)
					}
				case step.Hold:
					shell.HandleControl("flow_pause")
					time.Sleep(inFrames(2))
				case step.Release:
					shell.HandleControl("flow_resume")
				case step.Watch > 0:
					for limit := time.After(10 * time.Second); len(saw) < step.Watch; {
						select {
						case <-ready:
							saw = append(saw, terminalText(shell.PollMessages())...)
						case <-limit:
							t.Fatalf("step %d: saw only %q", i, saw)
						}
					}
					saw = saw[:step.Watch]
				default:
					for end := time.After(inFrames(12)); !slices.Contains(saw, Prompt); {
						select {
						case <-ready:
							saw = append(saw, terminalText(shell.PollMessages())...)
							continue
						case <-end:
						}
						break
					}
				}
				if !slices.Equal(saw, append([]string{}, step.Saw...)) {
					t.Errorf("step %d: saw %q, want %q", i, saw, step.Saw)
				}
			}
		})
	}
}

// Somebody who comes later sees the last output, and the prompt before there is any.
func TestSnapshotShowsTheLastOutput(t *testing.T) {
	shell := NewUshellConnector("s1", ConnectorConfig{Web: webOf{
		"http://web.example/a": "{\"version\": 2}\n[0, \"o\", \"picture\"]\n",
	}})
	shell.HandleInput(t.Context(), "cast http://web.example/a\r")
	if shell.waitAnimDone() != nil {
		t.Error("one that has not started plays something")
	}
	shell.Start()
	shows := func(want string) {
		t.Helper()
		if got := shell.GetSnapshot()["screen"]; got != want {
			t.Errorf("shows %q, want %q", got, want)
		}
	}
	shell.HandleInput(t.Context(), "nonsense\r")
	shows(ErrorMsg("unknown command: 'nonsense' — type "+Bold+"help"+Reset) + Prompt)
	shell.HandleInput(t.Context(), "cast http://web.example/a\r")
	waitAnim(t, shell)
	shows("picture")
}

// What is typed is polled as it comes, and what an animation drew goes with it.
func TestTypedOutputIsPolled(t *testing.T) {
	shell := NewUshellConnector("s1", ConnectorConfig{Web: webOf{
		"http://web.example/a": "{\"version\": 2}\n[0, \"o\", \"picture\"]\n",
	}})
	shell.Start()
	shell.PollMessages()
	shell.Type(t.Context(), "cast http://web.example/a\r")
	waitAnim(t, shell)
	shell.Type(t.Context(), "\x03")
	if got, want := terminalText(shell.PollMessages()), []string{"cast http://web.example/a\r\n", "^C\r\n", Prompt}; !slices.Equal(got, want) {
		t.Errorf("%q, want %q", got, want)
	}
}
