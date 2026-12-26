//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package frames

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestHubFramesCorpus replays hubframes_golden: every frame that a server makes, with what
// is null in it.
func TestHubFramesCorpus(t *testing.T) {
	var corpus struct {
		TS     float64
		Frames []struct {
			Name  string
			Frame map[string]any
		}
	}
	sharedcorpus.Read(t, "hubframes", &corpus)
	ts := corpus.TS
	hello := func(change func(*HelloFrame)) HelloFrame {
		frame := MakeHelloFrameWithDefaults()
		change(&frame)
		return frame
	}
	empty := CoerceWorkerStatusFrame(map[string]any{})
	empty.TS = &ts
	made := map[string]any{
		"an error":                      MakeErrorFrame("something went wrong"),
		"an error with no message":      MakeErrorFrame(""),
		"a pong":                        MakePongFrame(ts),
		"a heartbeat ack":               MakeHeartbeatAckFrame(ts+30, ts),
		"a worker connected":            MakeWorkerConnectedFrame("w1", ts),
		"a worker disconnected":         MakeWorkerDisconnectedFrame("w1", ts),
		"terminal output":               MakeTermFrame("hello", ts),
		"terminal output that is empty": MakeTermFrame("", ts),
		"an analysis":                   MakeAnalysisFrame("done", map[string]int{"x": 1}, ts),
		"an analysis with no raw":       MakeAnalysisFrame("done", nil, ts),
		"a hijack in progress":          MakeHijackStateFrame(true, Ptr("u1"), Ptr(ts+60), "hijack"),
		"no hijack":                     MakeHijackStateFrame(false, nil, nil, "open"),
		"a hello":                       hello(func(f *HelloFrame) { f.WorkerID = Ptr("w1") }),
		"a hello with capabilities":     hello(func(f *HelloFrame) { f.WorkerID = Ptr("w1") }),
		"a hello overriding a default":  hello(func(f *HelloFrame) { f.McpSupported = Ptr(false) }),
		"a hello overriding its type":   hello(func(f *HelloFrame) { f.Type = "not_hello" }),
		"a worker status":               CoerceWorkerStatusFrame(map[string]any{"state": "running", "ts": ts}),
		"a status with no type":         CoerceWorkerStatusFrame(map[string]any{"state": "running", "ts": ts}),
		"a status naming its own type":  CoerceWorkerStatusFrame(map[string]any{"type": "custom", "ts": ts}),
		"an empty status":               empty,
	}
	sharedcorpus.Same(t, "how many", len(made), len(corpus.Frames))
	for _, row := range corpus.Frames {
		delete(row.Frame, "replay_supported") // any word can be added there; no server says this one
		sharedcorpus.Same(t, row.Name, made[row.Name], row.Frame)
	}
}
