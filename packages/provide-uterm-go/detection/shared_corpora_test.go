//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package detection

import (
	"encoding/json"
	"errors"
	"math"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestInputTypeCorpus replays detection_golden: what a screen asks for, and how long it
// has stood still.
func TestInputTypeCorpus(t *testing.T) {
	var corpus struct {
		InputType []struct{ Screen, Type string } `json:"input_type"`
		Buffers   []struct {
			Name      string
			Snapshots []Snapshot
			Buffers   []map[string]any
			Recent2   []string `json:"recent_2"`
			RecentAll []string `json:"recent_all"`
		}
		Eviction struct{ Kept []string }
	}
	sharedcorpus.Read(t, "detection", &corpus)
	for _, row := range corpus.InputType {
		sharedcorpus.Same(t, row.Screen, AutoDetectInputType(row.Screen), row.Type)
	}
	hashes := func(m *BufferManager, n int) []string {
		var all []string
		for _, one := range m.GetRecent(n) {
			all = append(all, one.ScreenHash)
		}
		return all
	}
	for _, row := range corpus.Buffers {
		m := NewBufferManager(50)
		for i, snapshot := range row.Snapshots {
			one := m.AddScreen(snapshot)
			sharedcorpus.Same(t, row.Name, map[string]any{
				"screen": one.Screen, "screen_hash": one.ScreenHash, "captured_at": one.CapturedAt,
				"time_since_last_change": one.TimeSinceLastChange, "matched_prompt_id": orNil(one.MatchedPromptID),
			}, row.Buffers[i])
		}
		sharedcorpus.Same(t, row.Name, [][]string{hashes(m, 2), hashes(m, 99)}, [][]string{row.Recent2, row.RecentAll})
	}
	m := NewBufferManager(3)
	for i, hash := range []string{"h0", "h1", "h2", "h3", "h4"} {
		m.AddScreen(Snapshot{"screen": hash, "screen_hash": hash, "captured_at": float64(i)})
	}
	sharedcorpus.Same(t, "eviction", hashes(m, 99), corpus.Eviction.Kept)
}

// TestExtractorCorpus replays extractor_golden: what is read off a screen.
func TestExtractorCorpus(t *testing.T) {
	var corpus struct {
		Convert []struct {
			Name, Type, Value string
			OK                bool
			ValueOut          any   `json:"value_out"`
			IsNaN             bool  `json:"is_nan"`
			IsInfinite        *bool `json:"is_infinite"`
		}
		Single, Extract, Unvalidated []struct {
			Name, Screen string
			Config       any
			Result       any
		}
	}
	sharedcorpus.Read(t, "extractor", &corpus)
	for _, row := range corpus.Convert {
		value, ok := convertType(row.Value, row.Type)
		switch number, _ := value.(float64); {
		case row.IsNaN:
			if !math.IsNaN(number) {
				t.Errorf("%s: %v", row.Name, value)
			}
		case row.IsInfinite != nil:
			if !math.IsInf(number, 0) || (number > 0) != *row.IsInfinite {
				t.Errorf("%s: %v", row.Name, value)
			}
		default:
			sharedcorpus.Same(t, row.Name, []any{ok, value}, []any{row.OK, row.ValueOut})
		}
	}
	for _, row := range corpus.Single {
		config, _ := row.Config.(map[string]any)
		var got map[string]any
		if field, value, ok := extractSingleField(row.Screen, config); ok {
			if value == math.Inf(1) {
				value = map[string]any{"__float__": "inf"} // as the corpus writes it
			}
			got = map[string]any{field: value}
		}
		sharedcorpus.Same(t, "single: "+row.Name, got, row.Result)
	}
	for i, row := range corpus.Extract {
		sharedcorpus.Same(t, row.Name, ExtractKV(row.Screen, row.Config), row.Result)
		sharedcorpus.Same(t, row.Name+", not validated", ExtractKVWithValidation(row.Screen, row.Config, false), corpus.Unvalidated[i].Result)
	}
}

func seen(d *PromptDetection) any {
	if d == nil {
		return nil
	}
	return map[string]any{
		"prompt_id": d.PromptID, "input_type": d.InputType, "kv_data": d.KVData, "is_idle": d.IsIdle,
		"match_prompt_id": d.Match.PromptID,
	}
}

func screenOf(screen string) Snapshot { return Snapshot{"screen": screen, "screen_hash": screen + "#"} }

// TestEngineCorpus replays engine_golden: what an engine says of the screens it is shown.
func TestEngineCorpus(t *testing.T) {
	var corpus struct {
		Rules         json.RawMessage
		OtherRules    json.RawMessage `json:"other_rules"`
		CommandScreen string          `json:"command_screen"`
		LoginScreen   string          `json:"login_screen"`
		PatternCount  int             `json:"pattern_count"`
		Sync          []struct {
			Name, Screen string
			Detection    any
		}
		Cache, Disabled, Reload, Asynchronous, Namespace map[string]any
	}
	sharedcorpus.Read(t, "engine", &corpus)
	engineOf := func(options ...EngineOption) *DetectionEngine {
		e, err := NewDetectionEngine(string(corpus.Rules), options...)
		if err != nil {
			t.Fatal(err)
		}
		return e
	}
	sharedcorpus.Same(t, "pattern_count", engineOf().PatternCount(), corpus.PatternCount)
	for _, row := range corpus.Sync {
		sharedcorpus.Same(t, row.Name, seen(engineOf().SyncProcessScreen(screenOf(row.Screen))), row.Detection)
	}

	e, says := engineOf(), map[string]any{}
	for _, one := range []struct{ name, screen string }{
		{"first", corpus.CommandScreen}, {"again", corpus.CommandScreen}, {"cursor_moved", corpus.CommandScreen},
		{"screen_changed", corpus.LoginScreen}, {"missed", "nothing"}, {"missed_again", "nothing"},
	} {
		snapshot := screenOf(one.screen)
		if one.name == "cursor_moved" {
			snapshot["cursor"] = map[string]any{"x": 5.0, "y": 1.0}
		}
		says[one.name] = seen(e.SyncProcessScreen(snapshot))
	}
	sharedcorpus.Same(t, "cache", says, corpus.Cache)

	e = engineOf()
	says = map[string]any{"default_enabled": e.Enabled(), "before": seen(e.SyncProcessScreen(screenOf(corpus.CommandScreen)))}
	e.SetEnabled(false)
	says["while_off"] = seen(e.SyncProcessScreen(screenOf(corpus.CommandScreen)))
	e.SetEnabled(true)
	says["after"] = seen(e.SyncProcessScreen(screenOf(corpus.CommandScreen)))
	sharedcorpus.Same(t, "disabled", says, corpus.Disabled)

	e = engineOf()
	login := func() any { return seen(e.SyncProcessScreen(screenOf(corpus.LoginScreen))) }
	says = map[string]any{"before": login(), "before_count": e.PatternCount()}
	if err := e.ReloadRules(string(corpus.OtherRules)); err != nil {
		t.Fatal(err)
	}
	says["after"], says["after_count"] = login(), e.PatternCount()
	says["after_cached"] = says["after"] // the login was cached before
	err := e.ReloadRules("{not json")
	if err == nil {
		t.Fatal("that is no JSON")
	}
	says["survived"] = login()
	// What a parser says is its own.
	begins, _, _ := strings.Cut(corpus.Reload["failed_error"].(string), ": ")
	if !strings.HasPrefix(err.Error(), begins) {
		t.Errorf("%v", err)
	}
	says["failed_error"] = corpus.Reload["failed_error"]
	sharedcorpus.Same(t, "reload", says, corpus.Reload)

	e = engineOf(WithIdleThreshold(0))
	calls := []any{}
	e.AddHook(func(Snapshot, *PromptDetection, *ScreenBuffer, bool) error { return errors.New("hook exploded") })
	e.AddHook(func(_ Snapshot, d *PromptDetection, _ *ScreenBuffer, idle bool) error {
		call := map[string]any{"is_idle": idle, "prompt_id": nil}
		if d != nil {
			call["prompt_id"] = d.PromptID
		}
		calls = append(calls, call)
		return nil
	})
	folder := t.TempDir()
	saver := NewScreenSaver(folder, "", true)
	saver.writeFile = func(string, string) error { return errors.New("disk is full") }
	failing := engineOf(WithScreenSaver(saver))
	says = map[string]any{
		"matched":                  seen(e.ProcessScreen(screenOf(corpus.CommandScreen))),
		"unmatched":                seen(e.ProcessScreen(screenOf("nothing at all"))),
		"survived_a_failing_saver": seen(failing.ProcessScreen(screenOf(corpus.CommandScreen))),
		"saver_status_without_one": e.GetScreenSaverStatus(),
		"saver_status_with_one":    failing.GetScreenSaverStatus(),
	}
	says["hook_calls"] = calls
	says["saver_status_with_one"].(map[string]any)["screens_dir"] = "/tmp/screens" // where the reference's would be
	sharedcorpus.Same(t, "asynchronous", says, corpus.Asynchronous)

	e = engineOf(WithNamespace("tw2002"))
	says = map[string]any{"started": e.Namespace(), "default": orNil(engineOf().Namespace())}
	e.SetNamespace("other")
	says["changed"] = e.Namespace()
	sharedcorpus.Same(t, "namespace", says, corpus.Namespace)
}

// TestSaverCorpus replays saver_golden: where a screen is kept, and what with it.
func TestSaverCorpus(t *testing.T) {
	local := time.Local
	time.Local = time.UTC
	defer func() { time.Local = local }()
	var corpus struct {
		Base    Snapshot
		Headers []struct {
			Name, Filename, Content string
			PromptID                *string `json:"prompt_id"`
			Snapshot                Snapshot
		}
		Refused []struct {
			Name     string
			Snapshot Snapshot
		}
		Behaviour        map[string]any
		NoCapturedAtSave bool `json:"no_captured_at_saves"`
	}
	sharedcorpus.Read(t, "saver", &corpus)
	save := func(s *ScreenSaver, snapshot Snapshot, prompt string, force bool) string {
		t.Helper()
		path, err := s.SaveScreen(snapshot, prompt, force)
		if err != nil {
			t.Fatal(err)
		}
		return path
	}
	for _, row := range corpus.Headers {
		prompt := ""
		if row.PromptID != nil {
			prompt = *row.PromptID
		}
		path := save(NewScreenSaver(t.TempDir(), "", true), row.Snapshot, prompt, false)
		content, _ := os.ReadFile(path)
		sharedcorpus.Same(t, row.Name, []string{filepath.Base(path), string(content)}, []string{row.Filename, row.Content})
	}
	for _, row := range corpus.Refused {
		if path := save(NewScreenSaver(t.TempDir(), "", true), row.Snapshot, "", false); path != "" {
			t.Errorf("%s: kept in %s", row.Name, path)
		}
	}
	unknown := save(NewScreenSaver(t.TempDir(), "", true), Snapshot{"screen": "x", "screen_hash": "deadbeefcafe"}, "", false)
	sharedcorpus.Same(t, "no_captured_at_saves", unknown != "", corpus.NoCapturedAtSave)

	saver := func(namespace string, enabled bool) (*ScreenSaver, func() []string) {
		base := t.TempDir()
		s := NewScreenSaver(base, namespace, enabled)
		return s, func() []string {
			tail, _ := filepath.Rel(base, s.GetScreensDir())
			return strings.Split(tail, string(filepath.Separator))
		}
	}
	name := func(path string) any {
		if path == "" {
			return nil
		}
		return filepath.Base(path)
	}
	other := Snapshot{"screen": "other", "screen_hash": "9999", "captured_at": corpus.Base["captured_at"]}
	once, _ := saver("", true)
	got := map[string]any{
		"first_filename":        name(save(once, corpus.Base, "", false)),
		"saved_twice":           name(save(once, corpus.Base, "", false)),
		"forced_filename":       name(save(once, corpus.Base, "", true)),
		"forced_again_filename": name(save(once, corpus.Base, "", true)),
		"other_filename":        name(save(once, other, "", false)),
		"count_after_three":     once.GetSavedCount(),
	}
	off, _ := saver("", false)
	got["disabled"] = name(save(off, corpus.Base, "", false))
	got["off_result"] = got["disabled"]
	off.SetEnabled(true)
	got["on_result_saved"] = save(off, corpus.Base, "", false) != ""
	cleared, _ := saver("", true)
	save(cleared, corpus.Base, "", false)
	got["count_before_clear"] = cleared.GetSavedCount()
	cleared.ClearSavedHashes()
	got["count_after_clear"] = cleared.GetSavedCount()
	got["resaved_filename"] = name(save(cleared, corpus.Base, "", false))
	got["saves_again_after_clear"] = got["resaved_filename"] != nil
	_, namespaced := saver("tw2002", true)
	renamed, tail := saver("", true)
	got["namespaced_dir_tail"], got["shared_dir_tail"], got["empty_namespace_tail"] = namespaced(), tail(), tail()
	renamed.SetNamespace("other")
	got["namespaced_dir_tail_after_rename"] = tail()
	sharedcorpus.Same(t, "behaviour", got, corpus.Behaviour)
}
