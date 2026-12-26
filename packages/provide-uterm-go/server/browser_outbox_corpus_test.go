//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"os"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

const outboxIdleLimit = 10 * time.Minute

// readingBrowser is the connection to one browser: a write is done once the browser
// has read it.
type readingBrowser struct {
	mu      sync.Mutex
	got     []any
	closed  []any
	asked   int
	mayRead chan struct{}
	readsOn chan struct{}
}

func (b *readingBrowser) write(ctx context.Context, text string) error {
	select {
	case <-b.mayRead:
	case <-b.readsOn:
	case <-ctx.Done():
		return ctx.Err()
	}
	head, _, _ := strings.Cut(text, "|")
	head = head[strings.LastIndex(head, `"`)+1:]
	b.mu.Lock()
	defer b.mu.Unlock()
	if number, err := strconv.Atoi(head); err == nil {
		b.got = append(b.got, float64(number))
	} else {
		b.got = append(b.got, "last screen")
	}
	return nil
}

func (b *readingBrowser) reads(frames *int) {
	if frames == nil {
		close(b.readsOn)
		return
	}
	for range *frames {
		b.mayRead <- struct{}{}
	}
}

// told is what the browser got, how it was closed, and how often a screen was asked for.
func (b *readingBrowser) told() (got, closed []any, asked int) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.got, b.closed, b.asked
}

func (b *readingBrowser) peer() outboxPeer {
	return outboxPeer{
		write: b.write,
		close: func(code int, reason string) {
			b.mu.Lock()
			defer b.mu.Unlock()
			b.closed = []any{float64(code), reason}
		},
		lastScreen: func(context.Context) (string, error) {
			return controlchannel.EncodeControlFrame(map[string]any{"type": "snapshot", "x": "last|"})
		},
		askForScreen: func(context.Context) {
			b.mu.Lock()
			defer b.mu.Unlock()
			b.asked++
		},
	}
}

// numberedFrame is a frame of so many characters that begins with its number.
func numberedFrame(t *testing.T, number int, kind string, characters int) string {
	t.Helper()
	head := strconv.Itoa(number) + "|"
	if kind == "term" {
		return head + strings.Repeat(".", max(0, characters-len(head)))
	}
	encode := func(text string) string {
		frame, err := controlchannel.EncodeControlFrame(map[string]any{"type": kind, "x": text})
		if err != nil {
			t.Fatal(err)
		}
		return frame
	}
	return encode(head + strings.Repeat(".", max(0, characters-len(encode(head)))))
}

type slowBrowserRow struct {
	Name  string
	Steps []struct {
		Send      [][2]any
		AtOnce    [][2]any `json:"at_once"`
		ThenReads string   `json:"then_reads"`
		HeldUp    bool     `json:"held_up"`
		Reads     string
		Frames    *int
		Silent    bool
		Idle      bool
	}
	Browsers map[string]struct {
		Got    []any
		Closed []any
		Asked  int
	}
}

// TestSlowBrowserCorpus replays slowbrowser_golden: a browser that reads slowly holds
// up nobody else.
func TestSlowBrowserCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "slowbrowser_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var golden struct {
		Limits struct {
			Waiting   int
			FarBehind int `json:"far_behind"`
		}
		Rows []slowBrowserRow
	}
	if err := json.Unmarshal(raw, &golden); err != nil {
		t.Fatal(err)
	}
	if golden.Limits.Waiting != hub.MaxWaitingChars || golden.Limits.FarBehind != farBehindChars || len(golden.Rows) < 14 {
		t.Fatalf("%+v, %d rows", golden.Limits, len(golden.Rows))
	}
	for _, row := range golden.Rows {
		t.Run(row.Name, func(t *testing.T) { synctest.Test(t, func(t *testing.T) { replaySlowBrowsers(t, row) }) })
	}
}

func replaySlowBrowsers(t *testing.T, row slowBrowserRow) {
	settled := func() { time.Sleep(outboxHoldUp / 4) }
	pace := newSessionPace()
	browsers, outboxes := map[string]*readingBrowser{}, map[string]*browserOutbox{}
	for name := range row.Browsers {
		browsers[name] = &readingBrowser{mayRead: make(chan struct{}, 100), readsOn: make(chan struct{})}
		outboxes[name] = newBrowserOutbox(browsers[name].peer(), pace, outboxIdleLimit)
	}
	var gone sync.Map
	toAll := func(frames []string) {
		for _, frame := range frames {
			var all sync.WaitGroup
			for name, outbox := range outboxes {
				if _, is := gone.Load(name); is {
					continue
				}
				all.Go(func() {
					if outbox.send(frame) != nil {
						gone.Store(name, true)
					}
				})
			}
			all.Wait()
		}
	}
	count := 0
	sender := make(chan struct{})
	close(sender)
	for at, step := range row.Steps {
		switch {
		case step.AtOnce != nil:
			<-sender
			var all sync.WaitGroup
			for _, frame := range step.AtOnce {
				text := numberedFrame(t, count, frame[0].(string), int(frame[1].(float64)))
				count++
				all.Go(func() { toAll([]string{text}) })
				synctest.Wait() // so that they come in order, and no time has passed
			}
			browsers[step.ThenReads].reads(nil)
			all.Wait()
			settled()
		case step.Send != nil:
			<-sender
			var frames []string
			for _, frame := range step.Send {
				frames = append(frames, numberedFrame(t, count, frame[0].(string), int(frame[1].(float64))))
				count++
			}
			done := make(chan struct{})
			sender = done
			go func() { defer close(done); toAll(frames) }()
			settled()
			heldUp := true
			select {
			case <-done:
				heldUp = false
			default:
			}
			if heldUp != step.HeldUp {
				t.Errorf("step %d: held up %v, want %v", at, heldUp, step.HeldUp)
			}
		case step.Reads != "":
			browsers[step.Reads].reads(step.Frames)
			settled()
		case step.Silent:
			time.Sleep(2 * outboxHoldUp)
		case step.Idle:
			time.Sleep(2 * outboxIdleLimit)
		}
	}
	<-sender
	settled()
	for name, outbox := range outboxes {
		outbox.stop()
		want := row.Browsers[name]
		got, closed, asked := browsers[name].told()
		if len(got)+len(want.Got) > 0 && !reflect.DeepEqual(got, want.Got) {
			t.Errorf("%s got %v, want %v", name, got, want.Got)
		}
		if !reflect.DeepEqual(closed, want.Closed) || asked != want.Asked {
			t.Errorf("%s closed %v, asked %d; want %v, %d", name, closed, asked, want.Closed, want.Asked)
		}
	}
	if len(pace.outboxes) != 0 {
		t.Errorf("%d outboxes are left", len(pace.outboxes))
	}
}
