//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"context"
	"fmt"
	"math"
	"net/http"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

const (
	// defaultCastFPS is the speed a recording plays at.
	defaultCastFPS = 15.0
	// maxCastFrames is the most frames a recording is cut into: 18 hours at
	// the default speed.
	maxCastFrames = 1_000_000
)

// castSlot is the frame that time ts falls in, held to 0..maxCastFrames+1.
func castSlot(ts, frameDur float64) int {
	return int(min(max(ts/frameDur, 0), maxCastFrames+1))
}

// cmdCast fetches and replays an asciicast v2 (.cast) file. Port of
// commands/cast.py:cmd_cast.
func cmdCast(ctx context.Context, web http.RoundTripper, arg string) Result {
	tokens := pyFields(arg)
	url := ""
	loop := false
	targetFPS := defaultCastFPS

	for i := 0; i < len(tokens); {
		tok := tokens[i]
		switch {
		case tok == "--loop":
			loop = true
			i++
		case tok == "--fps" && i+1 < len(tokens):
			f, ok := speed(tokens[i+1])
			if !ok {
				return textResult(ErrorMsg("invalid --fps value: "+tokens[i+1]) + Prompt)
			}
			targetFPS = f
			i += 2
		case !strings.HasPrefix(tok, "--"):
			url = tok
			i++
		default:
			return textResult(ErrorMsg("unknown flag: "+tok) + Prompt)
		}
	}

	if url == "" {
		return textResult(ErrorMsg("usage: cast [--fps N] [--loop] <url>") + Prompt)
	}

	recording, err := download(ctx, web, url)
	if err != nil {
		return textResult(ErrorMsg("cannot fetch: "+err.Error()) + Prompt)
	}

	rawLines := nonBlankLines(screen.DecodeUTF8(recording))
	if len(rawLines) == 0 {
		return textResult(ErrorMsg("empty cast file") + Prompt)
	}

	var header any
	if err := boundedjson.Unmarshal([]byte(rawLines[0]), &header); err != nil {
		return textResult(ErrorMsg("invalid cast header: "+err.Error()) + Prompt)
	}
	hm, isMap := header.(map[string]any)
	if !isMap {
		return textResult(ErrorMsg("invalid cast header: header is not an object") + Prompt)
	}
	if hm["version"] != 2.0 {
		return textResult(ErrorMsg("unsupported asciicast version: "+pyValue(hm["version"])) + Prompt)
	}

	type event struct {
		ts   float64
		data string
	}
	var events []event
	for _, raw := range rawLines[1:] {
		var ev any
		if err := boundedjson.Unmarshal([]byte(raw), &ev); err != nil {
			continue
		}
		arr, isArr := ev.([]any)
		if !isArr || len(arr) < 3 || arr[1] != "o" {
			continue
		}
		ts, tsOK := toFloat(arr[0])
		if !tsOK || math.IsNaN(ts) || math.IsInf(ts, 0) {
			continue
		}
		events = append(events, event{ts: ts, data: pyValue(arr[2])})
	}

	if len(events) == 0 {
		return textResult(ErrorMsg("no output events in cast file") + Prompt)
	}

	frameDur := 1.0 / targetFPS
	nFrames := max(castSlot(events[len(events)-1].ts+frameDur, frameDur), 1)
	if nFrames > maxCastFrames {
		return textResult(ErrorMsg(fmt.Sprintf("cast file is too long (more than %d frames)", maxCastFrames)) + Prompt)
	}

	buckets := make([]string, nFrames)
	for _, e := range events {
		buckets[min(castSlot(e.ts, frameDur), nFrames-1)] += e.data
	}

	frames := []string{ClearScreen}
	started := false
	for _, bucket := range buckets {
		if bucket != "" || started {
			started = true
			frames = append(frames, bucket)
		}
	}

	if len(frames) <= 1 {
		return textResult(ErrorMsg("cast file has no displayable output") + Prompt)
	}

	return animatedResult(AnimatedResult{Frames: frames, FPS: targetFPS, Loop: loop})
}

// nonBlankLines splits text at newlines only, for a line separator may stand in an
// event's text, and drops the blank ones.
func nonBlankLines(text string) []string {
	var out []string
	for _, ln := range strings.Split(text, "\n") {
		if pyStrip(ln) != "" {
			out = append(out, ln)
		}
	}
	return out
}

// toFloat is the reference's float() of a JSON value.
func toFloat(v any) (float64, bool) {
	switch x := v.(type) {
	case float64:
		return x, true
	case bool:
		if x {
			return 1, true
		}
		return 0, true
	case string:
		f, err := strconv.ParseFloat(pyStrip(x), 64)
		return f, err == nil && !strings.ContainsAny(x, "xX")
	default:
		return 0, false
	}
}

// pyValue is the reference's str() of a JSON scalar.
func pyValue(v any) string {
	switch x := v.(type) {
	case nil:
		return "None"
	case bool:
		if x {
			return "True"
		}
		return "False"
	case float64:
		if x == math.Trunc(x) && math.Abs(x) < 1e15 {
			return strconv.FormatInt(int64(x), 10)
		}
	}
	return fmt.Sprint(v)
}
