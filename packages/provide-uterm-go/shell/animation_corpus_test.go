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

// What moves waits while nobody can follow it, and none begins once the session has ended.
func TestAnimationWaitsForWhoeverFollows(t *testing.T) {
	picture := "{\"version\": 2}\n[0, \"o\", \"picture\"]\n"
	shell := NewUshellConnector("s1", ConnectorConfig{Web: webOf{"http://web.example/a": picture}})
	const ends = "cast http://web.example/a\r"
	if got := terminalText(shell.HandleInput(t.Context(), ends+"help\r")); len(got) != 1 || shell.waitAnimDone() != nil {
		t.Errorf("one that has not started plays something, or goes on: %q", got)
	}
	shell.Start()
	shell.PollMessages()
	waits := func(c *UshellConnector) {
		t.Helper()
		select {
		case <-c.waitAnimDone():
			t.Error("it goes on")
		case <-time.After(300 * time.Millisecond):
		}
	}
	shell.HandleControl("flow_pause")
	shell.HandleInput(t.Context(), ends)
	waits(shell)
	shell.HandleControl("flow_resume")
	waitAnim(t, shell)
	if got := terminalText(shell.PollMessages()); !slices.Equal(got, []string{ClearScreen, "picture", Prompt}) {
		t.Errorf("%q", got)
	}

	for range maxPending / 2 {
		shell.Type(t.Context(), "\r") // the new line, and a prompt
	}
	shell.HandleInput(t.Context(), ends)
	waits(shell)
	if got := len(shell.PollMessages()); got != maxPending {
		t.Errorf("%d frames wait", got)
	}
	waitAnim(t, shell)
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
