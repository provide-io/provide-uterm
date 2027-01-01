//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"errors"
	"math"
	"regexp"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// errHalfCharacter reports a text that holds half of a character, which no viewer
// can be sent.
var errHalfCharacter = errors.New("half of a character")

// buildWorkerFrame checks a snapshot, analysis or status frame of a worker and
// builds it anew, so that nobody is shown what is not what its type says. A part
// that is missing is null or has its default. text is the JSON of msg. Port of
// _build_worker_frame.
func buildWorkerFrame(msg map[string]any, text string, now float64) (map[string]any, error) {
	if controlchannel.HasLoneSurrogate(text) {
		return nil, errHalfCharacter
	}
	switch msg["type"] {
	case "snapshot":
		return buildSnapshot(msg, now)
	case "analysis":
		return map[string]any{
			"type":      "analysis",
			"formatted": frameString(msg, "formatted"),
			"raw":       msg["raw"],
			"ts":        safeFloat(msg["ts"], now),
		}, nil
	default: // A status, of which nothing is known.
		if _, dated := msg["ts"]; !dated {
			msg["ts"] = now
		}
		return msg, nil
	}
}

func buildSnapshot(msg map[string]any, now float64) (map[string]any, error) {
	cursor, err := buildCursor(msg)
	if err != nil {
		return nil, err
	}
	switch msg["prompt_detected"].(type) {
	case nil, map[string]any:
	default:
		return nil, errors.New("prompt_detected: not an object")
	}
	switch msg["raw_tail"].(type) {
	case nil, string:
	default:
		return nil, errors.New("raw_tail: not a text")
	}
	atEnd, said := msg["cursor_at_end"]
	frame := map[string]any{
		"type":               "snapshot",
		"screen":             frameString(msg, "screen"),
		"cursor":             cursor,
		"cols":               safeSize(msg["cols"], 80),
		"rows":               safeSize(msg["rows"], 25),
		"screen_hash":        frameString(msg, "screen_hash"),
		"cursor_at_end":      !said || deckmux.PythonTruthy(atEnd),
		"has_trailing_space": deckmux.PythonTruthy(msg["has_trailing_space"]),
		"prompt_detected":    msg["prompt_detected"],
		"raw_tail":           msg["raw_tail"],
		"chunks_read":        ingestCounter(msg["chunks_read"]),
		"bytes_read":         ingestCounter(msg["bytes_read"]),
		"ts":                 safeFloat(msg["ts"], now),
	}
	if repaint, ok := msg["ansi_repaint"].(string); ok && repaint != "" {
		frame["ansi_repaint"] = repaint
	}
	return frame, nil
}

// buildCursor returns the cursor's coordinates as integers; null stays null.
func buildCursor(msg map[string]any) (any, error) {
	given, said := msg["cursor"]
	if !said {
		return map[string]any{"x": 0, "y": 0}, nil
	}
	if given == nil {
		return nil, nil
	}
	axes, ok := given.(map[string]any)
	if !ok {
		return nil, errors.New("cursor: not an object")
	}
	cursor := map[string]any{}
	for axis, position := range axes {
		if cursor[axis], ok = laxInt(position); !ok {
			return nil, errors.New("cursor: not an integer")
		}
	}
	return cursor, nil
}

// frameString is str() of a part of a frame, "" when it is missing.
func frameString(msg map[string]any, key string) string {
	if value, said := msg[key]; said {
		return screen.PyStr(value)
	}
	return ""
}

// frameNumber is a number of a frame, from either decoder.
func frameNumber(value any) (float64, bool) {
	switch v := value.(type) {
	case json.Number:
		number, err := v.Float64()
		return number, err == nil
	case float64:
		return v, true
	case bool:
		if v {
			return 1, true
		}
		return 0, true
	}
	return 0, false
}

// asWhole is number as an int if nothing is lost by it.
func asWhole(number float64) (int, bool) {
	return int(number), number == math.Trunc(number) && math.Abs(number) < 1<<63
}

// floatText is a finite number as float() reads it from ASCII, which has
// underscores between digits only.
var floatText = regexp.MustCompile(strings.ReplaceAll(`^[+-]?(D\.?(D)?|\.D)([eE][+-]?D)?$`, "D", `[0-9]+(_[0-9]+)*`))

// laxInt reads an integer as pydantic does by default: a whole number, a flag or
// a text of either.
func laxInt(value any) (int, bool) {
	if text, isText := value.(string); isText {
		number, _, ok := serverconfig.ReadInt(text)
		return number, ok
	}
	if number, ok := frameNumber(value); ok {
		return asWhole(number)
	}
	return 0, false
}

// safeSize reads a number of columns or rows as int() does, or gives byDefault
// for what is none or less than one. Port of _safe_int.
func safeSize(value any, byDefault int) int {
	size := 0
	if text, isText := value.(string); isText {
		if number, pointed, ok := serverconfig.ReadInt(text); ok && !pointed {
			size = number
		}
	} else if number, ok := frameNumber(value); ok {
		size, _ = asWhole(math.Trunc(number))
	}
	if size < 1 {
		return byDefault
	}
	return size
}

// safeFloat reads a number as float() does, or gives byDefault for what is none
// or not finite, which no frame can carry. Port of _safe_float.
func safeFloat(value any, byDefault float64) float64 {
	if text, isText := value.(string); isText {
		text = strings.TrimSpace(text)
		if number, err := strconv.ParseFloat(strings.ReplaceAll(text, "_", ""), 64); err == nil && floatText.MatchString(text) {
			return number
		}
		return byDefault
	}
	if number, ok := frameNumber(value); ok {
		return number
	}
	return byDefault
}

// ingestCounter is a worker's count of what it has read, or null. A worker that
// does not count must not look like one that has read nothing. Port of _opt_int.
func ingestCounter(value any) any {
	if _, isFlag := value.(bool); isFlag {
		return nil
	}
	if text, isNumber := value.(json.Number); isNumber && strings.ContainsAny(string(text), ".eE") {
		return nil
	}
	if number, ok := frameNumber(value); ok {
		if count, whole := asWhole(number); whole {
			return count
		}
	}
	return nil
}
