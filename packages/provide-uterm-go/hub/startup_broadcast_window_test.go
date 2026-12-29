//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

// What is broadcast to a session while a browser of it is still being greeted reaches
// that browser once it is.

import (
	"encoding/json"
	"errors"
	"math"
	"os"
	"reflect"
	"regexp"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
)

func httpReqFrame(id, url string) map[string]any {
	return map[string]any{
		"type":     "http_req",
		"id":       id,
		"method":   "GET",
		"url":      url,
		"_channel": "http",
	}
}

// sentURLs returns the order the browser actually received request URLs in.
func sentURLs(ws *fakeBrowserWS, urls ...string) []string {
	var seen []string
	for _, payload := range ws.payloads() {
		for _, url := range urls {
			if strings.Contains(payload, url) {
				seen = append(seen, url)
			}
		}
	}
	return seen
}

type connectingRow struct {
	Name   string
	Screen bool
	Frames [][2]any
	Got    []any
	Closed []any
	Asked  int
}

func readSlowBrowserCorpus(t *testing.T, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/slowbrowser_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, into); err != nil {
		t.Fatal(err)
	}
}

// decodeAll is what payloads say, with output that is one after the other as one.
func decodeAll(t *testing.T, payloads []string) []any {
	t.Helper()
	events, err := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(strings.Join(payloads, ""))
	if err != nil {
		t.Fatal(err)
	}
	var got []any
	for _, event := range events {
		switch event := event.(type) {
		case controlchannel.DataChunk:
			got = append(got, event.Data)
		case controlchannel.ControlChunk:
			got = append(got, event.Control)
		}
	}
	return got
}

// TestConnectingCorpus replays slowbrowser_golden § connecting.
func TestConnectingCorpus(t *testing.T) {
	var corpus struct {
		Limits     struct{ Waiting int }
		Connecting []connectingRow
	}
	readSlowBrowserCorpus(t, &corpus)
	if corpus.Limits.Waiting != MaxWaitingChars || len(corpus.Connecting) < 16 {
		t.Fatalf("%d may wait, %d rows", corpus.Limits.Waiting, len(corpus.Connecting))
	}
	for _, row := range corpus.Connecting {
		t.Run(row.Name, func(t *testing.T) { replayConnecting(t, row) })
	}
}

func replayConnecting(t *testing.T, row connectingRow) {
	h, _ := newTestHub(t, nil)
	worker, browser := &fakeWorkerWS{}, newBrowserWS("b")
	if _, err := h.RegisterWorker(bg(), "w", worker); err != nil {
		t.Fatal(err)
	}
	state := h.registry.Get("w")
	if row.Screen {
		state.LastSnapshot = map[string]any{"type": "snapshot", "x": "last|"}
	}
	_, _ = h.Conn.RegisterBrowser(bg(), "w", browser, "viewer", true)
	before := len(worker.sent)
	greeted := false
	greet := func() {
		greeted = true
		err := h.ActivateBrowserBroadcasts(bg(), "w", browser)
		if (err != nil) != (row.Closed != nil) || err != nil && !errors.Is(err, ErrTooSlow) {
			t.Errorf("greeted: %v", err)
		}
	}
	for number, frame := range row.Frames {
		kind, characters := frame[0].(string), int(frame[1].(float64))
		head := strconv.Itoa(number) + "|"
		if kind == "live" && !greeted {
			greet()
		}
		switch kind {
		case "hijack_state":
			_ = h.BroadcastHijackState(bg(), "w")
		case "term", "live":
			data := head + strings.Repeat(".", max(0, characters-len(head)))
			_ = h.Broadcast(bg(), "w", map[string]any{"type": "term", "data": data})
		default:
			msg := map[string]any{"type": kind, "x": head}
			if kind == "http_req" {
				msg["_channel"] = "http"
			}
			bare, _ := encodeBrowserFrame(msg)
			msg["x"] = head + strings.Repeat(".", characters-len(bare))
			if kind == "snapshot" {
				state.LastSnapshot = msg
			}
			_ = h.Broadcast(bg(), "w", msg)
		}
	}
	if !greeted {
		greet()
	}
	got := []any{}
	for _, sent := range decodeAll(t, browser.payloads()) {
		switch sent := sent.(type) {
		case string:
			for _, match := range regexp.MustCompile(`(\d+)\|`).FindAllStringSubmatch(sent, -1) {
				number, _ := strconv.ParseFloat(match[1], 64)
				got = append(got, number)
			}
		case map[string]any:
			head, _, _ := strings.Cut(str(sent["x"]), "|")
			if number, err := strconv.ParseFloat(head, 64); err == nil {
				got = append(got, number)
			} else if head == "last" {
				got = append(got, "last screen")
			} else {
				got = append(got, sent["type"])
			}
		}
	}
	if !reflect.DeepEqual(got, row.Got) || len(worker.sent)-before != row.Asked {
		t.Errorf("got %v, asked %d; want %v, %d", got, len(worker.sent)-before, row.Got, row.Asked)
	}
	var closed []any
	if browser.closed {
		closed = []any{float64(browser.closeCode), browser.closeMsg}
	}
	if !reflect.DeepEqual(closed, row.Closed) {
		t.Errorf("closed %v, want %v", closed, row.Closed)
	}
}

// TestConnectingPolicyCorpus replays slowbrowser_golden § connecting_policy.
func TestConnectingPolicyCorpus(t *testing.T) {
	var corpus struct {
		Rows []struct {
			Role   string
			Fail   bool
			Frames []map[string]any
			Got    []any
			Ended  bool
		} `json:"connecting_policy"`
	}
	readSlowBrowserCorpus(t, &corpus)
	if len(corpus.Rows) < 4 {
		t.Fatalf("%d rows", len(corpus.Rows))
	}
	down := errors.New("no answer")
	for at, row := range corpus.Rows {
		policy := roleRules{rules: map[string][]RedactionRule{"viewer": {{Pattern: "SECRET", Replacement: "[X]"}}}}
		if row.Fail {
			policy.err = down
		}
		h, _ := newTestHub(t, func(cfg *TermHubConfig) { cfg.OutputPolicyGate = policy })
		browser := newBrowserWS("b")
		_, _ = h.Conn.RegisterBrowser(bg(), "w", browser, row.Role, true)
		for _, frame := range row.Frames {
			_ = h.Broadcast(bg(), "w", frame)
		}
		if err := h.ActivateBrowserBroadcasts(bg(), "w", browser); errors.Is(err, down) != row.Ended {
			t.Errorf("row %d: greeted: %v", at, err)
		}
		if got := decodeAll(t, browser.payloads()); len(got)+len(row.Got) > 0 && !reflect.DeepEqual(got, row.Got) {
			t.Errorf("row %d:\n  go:     %v\n  python: %v", at, got, row.Got)
		}
	}
}

// What is said while a browser is told what was held takes its place behind that.
func TestWhatIsSaidMeanwhileComesAfterWhatWasHeld(t *testing.T) {
	h, _ := newTestHub(t, nil)
	ws := newHookBrowser("b")
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", true)
	_ = h.Broadcast(bg(), "w1", httpReqFrame("r1", "/api/one"))
	_ = h.Broadcast(bg(), "w1", httpReqFrame("r2", "/api/two"))
	ws.onSend = func(string) error {
		ws.onSend = nil
		return h.Broadcast(bg(), "w1", httpReqFrame("r3", "/api/three"))
	}
	if err := h.ActivateBrowserBroadcasts(bg(), "w1", ws); err != nil {
		t.Fatal(err)
	}
	_ = h.Broadcast(bg(), "w1", httpReqFrame("r4", "/api/four"))
	want := []string{"/api/one", "/api/two", "/api/three", "/api/four"}
	if got := sentURLs(ws.fakeBrowserWS, want...); !reflect.DeepEqual(got, want) {
		t.Errorf("got %v", got)
	}
	if len(h.startupPendingFrames) != 0 {
		t.Error("something is held for a browser that has been greeted")
	}
}

// Whoever only watches is not told of the people afterwards either.
func TestWhatIsForThePeopleIsNotHeldForAWatcher(t *testing.T) {
	h, _ := newTestHub(t, nil)
	watcher := watchingBrowser{newBrowserWS("w")}
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", watcher, "viewer", true)
	_ = h.Broadcast(bg(), "w1", map[string]any{"type": "presence_leave", "user_id": "departed"})
	_ = h.Broadcast(bg(), "w1", map[string]any{"type": "status", "state": "running"})
	_ = h.ActivateBrowserBroadcasts(bg(), "w1", watcher)
	if got := decodeAll(t, watcher.payloads()); len(got) != 1 || got[0].(map[string]any)["type"] != "status" {
		t.Errorf("got %v", got)
	}
}

func TestDisconnectingBrowserDropsItsBacklog(t *testing.T) {
	h, _ := newTestHub(t, nil)
	ws := newBrowserWS("b")
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", true)
	_ = h.Broadcast(bg(), "w1", httpReqFrame("r1", "/api/users"))
	_, _ = h.Conn.CleanupBrowserDisconnect(bg(), "w1", ws, false)
	if len(h.startupPendingFrames)+len(h.startupPendingBrowsers) != 0 {
		t.Error("a browser that has gone kept its backlog")
	}
}

// It stays pending, so that no broadcast is sent to it; its disconnect clears both.
func TestSocketThatCannotTakeItsBacklogDropsIt(t *testing.T) {
	h, _ := newTestHub(t, nil)
	ws := newHookBrowser("b")
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", true)
	_ = h.Broadcast(bg(), "w1", httpReqFrame("r1", "/api/users"))
	ws.onSend = func(string) error {
		_ = h.Broadcast(bg(), "w1", httpReqFrame("r2", "/api/more"))
		return errors.New("socket gone")
	}
	if err := h.ActivateBrowserBroadcasts(bg(), "w1", ws); err != nil {
		t.Errorf("greeted: %v", err)
	}
	if len(h.startupPendingFrames) != 0 {
		t.Error("it kept its backlog")
	}
	if !h.startupPendingBrowsers[ws] {
		t.Error("it is sent more")
	}
}

// The last screen in place of output that was dropped, which cannot be sent.
func TestALastScreenThatCannotBeWritten(t *testing.T) {
	h, _ := newTestHub(t, nil)
	registerWorkerState(h, "w1", &fakeWorkerWS{}).LastSnapshot = map[string]any{"cursor": math.NaN()}
	ws := newBrowserWS("b")
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", true)
	_ = h.Broadcast(bg(), "w1", map[string]any{"type": "term", "data": strings.Repeat(".", MaxWaitingChars+1)})
	if err := h.ActivateBrowserBroadcasts(bg(), "w1", ws); err == nil {
		t.Error("it is taken for told")
	}
}

// Without knowing who it is, the policy cannot be asked for them.
func TestOutputIsNotToldToWhoeverCannotBeIdentified(t *testing.T) {
	h, _ := newTestHub(t, func(cfg *TermHubConfig) {
		cfg.OutputPolicyGate = roleRules{}
		cfg.IdentityProvider = errIdentityProvider{}
	})
	ws := newBrowserWS("b")
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", true)
	_ = h.Broadcast(bg(), "w1", map[string]any{"type": "term", "data": "x"})
	if err := h.ActivateBrowserBroadcasts(bg(), "w1", ws); err == nil || ws.count() != 0 {
		t.Errorf("greeted: %v, sent %d", err, ws.count())
	}
}

func TestWSIdleTimeoutIsTheConfiguredOne(t *testing.T) {
	h, _ := newTestHub(t, func(cfg *TermHubConfig) { cfg.WSIdleTimeoutS = 12.5 })
	mustEqual(t, h.WSIdleTimeout(), 12500*time.Millisecond, "idle timeout")
}
