//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"maps"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestJoinScreenTimeout(t *testing.T) {
	var corpus struct {
		Seconds int
		Warning map[string]any
		Cases   []struct {
			Mode   string
			Asked  int
			Warned bool
		}
	}
	sharedcorpus.Read(t, "joinscreentimeout", &corpus)
	if len(corpus.Cases) != 3 || corpus.Seconds != screenQuestionLostS {
		t.Fatal("missing timeout decisions")
	}
	for _, row := range corpus.Cases {
		mode := row.Mode
		t.Run(mode, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				h, _ := newTestHub(t, func(c *TermHubConfig) { c.JoinScreenTimeout = mode })
				worker := &fakeWorkerWS{}
				st := registerWorkerState(h, "w1", worker)
				first, second, other := newBrowserWS("first"), newBrowserWS("second"), newBrowserWS("other")
				for _, ws := range []*fakeBrowserWS{first, second, other} {
					st.Browsers[ws] = "viewer"
				}
				waits(t, h, first)
				waits(t, h, second)
				left := newBrowserWS("gone")
				st.Browsers[left] = "viewer"
				waits(t, h, left)
				if _, err := h.CleanupBrowserDisconnect(bg(), "w1", left, false); err != nil {
					t.Fatal(err)
				}
				time.Sleep(time.Duration(corpus.Seconds)*time.Second - time.Nanosecond)
				synctest.Wait()
				if len(worker.payloads()) != 1 || len(first.payloads()) != 0 {
					t.Fatal("early or duplicate action")
				}
				time.Sleep(time.Nanosecond)
				synctest.Wait()
				check := func() {
					payloads := worker.payloads()
					if len(payloads) != 1+row.Asked {
						t.Fatal("wrong number of requests")
					}
					if row.Asked == 1 {
						original := decodeOneControl(t, payloads[0])
						retry := decodeOneControl(t, payloads[1])
						if retry["type"] != "snapshot_req" || !IsForThoseWhoWait(retry["req_id"]) || retry["req_id"] == original["req_id"] {
							t.Fatal("retry needs its own request id")
						}
					}
					if len(left.payloads()) != 0 || len(other.payloads()) != 0 {
						t.Fatal("unrelated viewer notified")
					}
					for _, ws := range []*fakeBrowserWS{first, second} {
						if row.Warned {
							if len(ws.payloads()) != 1 || !maps.Equal(decodeOneControl(t, ws.last()), corpus.Warning) {
								t.Fatal("missing timeout warning")
							}
						} else if len(ws.payloads()) != 0 {
							t.Fatal("unexpected warning")
						}
					}
				}
				check()
				time.Sleep(10 * time.Second)
				synctest.Wait()
				check()
			})
		})
	}
}

func TestJoinScreenTimeoutCancellation(t *testing.T) {
	for _, stop := range []string{"answer", "depart", "disconnect", "replace"} {
		t.Run(stop, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				h, _ := newTestHub(t, func(c *TermHubConfig) { c.JoinScreenTimeout = "retry" })
				worker, next := &fakeWorkerWS{}, &fakeWorkerWS{}
				st := registerWorkerState(h, "w1", worker)
				ws := newBrowserWS("viewer")
				st.Browsers[ws] = "viewer"
				waits(t, h, ws)
				asked := st.ScreenAskedAt
				switch stop {
				case "answer":
					answers(t, h, worker, "ok")
				case "depart":
					if _, err := h.CleanupBrowserDisconnect(bg(), "w1", ws, false); err != nil {
						t.Fatal(err)
					}
				case "disconnect":
					h.DeregisterWorker(bg(), "w1", worker)
				case "replace":
					if _, err := h.RegisterWorkerWithTransport(bg(), "w1", next, false, h.NextArrival()); err != nil {
						t.Fatal(err)
					}
				}
				if st.screenTimer != nil {
					t.Fatal("timer still scheduled")
				}
				h.screenTimeout("w1", asked) // simulate a callback that already started
				time.Sleep(6 * time.Second)
				synctest.Wait()
				if len(worker.payloads()) != 1 || len(next.payloads()) != 0 {
					t.Fatal("late retry")
				}
			})
		})
	}
}
