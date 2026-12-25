//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"io/fs"
	"log/slog"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// filesIn lists the names in dir.
func filesIn(t *testing.T, dir string) []string {
	t.Helper()
	entries, err := fs.ReadDir(os.DirFS(dir), ".")
	if err != nil {
		t.Fatal(err)
	}
	names := make([]string, len(entries))
	for i, entry := range entries {
		names[i] = entry.Name()
	}
	return names
}

// A server that runs sweeps deletes the recordings past their retention, and
// those only: of a local store, with a retention.
func TestRecordingsAreDeletedPastTheirRetention(t *testing.T) {
	for _, row := range []struct {
		store     string
		retention int64
		left      []string
	}{
		{"local", 3600, []string{"kept.jsonl", "old.txt", "stuck.jsonl"}},
		{"local", 0, []string{"kept.jsonl", "old.jsonl", "old.txt", "stuck.jsonl"}},
		{"memory", 3600, []string{"kept.jsonl", "old.jsonl", "old.txt", "stuck.jsonl"}},
	} {
		dir := t.TempDir()
		synctest.Test(t, func(t *testing.T) {
			// At the sweep, one is as old as the retention and one a second younger.
			swept := time.Now().Add(recordingSweepInterval)
			for name, age := range map[string]time.Duration{
				"old.jsonl": time.Hour, "kept.jsonl": time.Hour - time.Second, "old.txt": 2 * time.Hour, "stuck.jsonl": time.Hour,
			} {
				path := filepath.Join(dir, name)
				if name == "stuck.jsonl" {
					mustDo(t, os.MkdirAll(filepath.Join(path, "below"), 0o700)) // cannot be removed
				} else {
					mustDo(t, os.WriteFile(path, nil, 0o600))
				}
				mustDo(t, os.Chtimes(path, swept, swept.Add(-age)))
			}
			var log strings.Builder
			ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
				cfg.Recording.Directory, cfg.Recording.StoreType, cfg.Recording.RetentionS = dir, row.store, row.retention
				deps.Logger = slog.New(slog.NewTextHandler(&log, nil))
			})
			ctx, cancel := context.WithCancel(t.Context())
			ts.srv.StartSweeps(ctx)
			time.Sleep(recordingSweepInterval)
			synctest.Wait()
			cancel()
			ts.srv.sweepWG.Wait()
			if left := filesIn(t, dir); !reflect.DeepEqual(left, row.left) {
				t.Errorf("%s, %d s: left %v", row.store, row.retention, left)
			}
			if !slices.Contains(row.left, "old.jsonl") &&
				(!strings.Contains(log.String(), "recording_retention_sweep_error") || !strings.Contains(log.String(), "age_s=3600")) {
				t.Errorf("logged %s", log.String())
			}
		})
	}
}

// A recording that goes by itself, and a directory not made yet, are no matter.
func TestASweepOfRecordingsThatAreNotThere(t *testing.T) {
	dir := t.TempDir()
	mustDo(t, os.Symlink(filepath.Join(dir, "gone"), filepath.Join(dir, "gone.jsonl")))
	for _, directory := range []string{dir, filepath.Join(dir, "none")} {
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, _ *Deps) {
			cfg.Recording.Directory, cfg.Recording.RetentionS = directory, 1
		})
		ts.srv.sweepRecordings(t.Context())
	}
	if left := filesIn(t, dir); len(left) != 1 {
		t.Errorf("left %v", left)
	}
}

// The control plane is reaped as often as the configuration says, and goes on
// after a failure.
func TestTheControlPlaneIsReaped(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var log strings.Builder
		var asked []float64
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			cfg.ControlPlane.ReapIntervalS, cfg.ControlPlane.ReapRetentionS = 60, 7
			deps.Logger = slog.New(slog.NewTextHandler(&log, nil))
			deps.Reap = func(_ context.Context, now float64, retentionS int) (int, error) {
				asked = append(asked, now, float64(retentionS))
				return []int{0, 3, 0}[len(asked)/2-1], []error{errors.New("database is locked"), nil, nil}[len(asked)/2-1]
			}
		})
		ctx, cancel := context.WithCancel(t.Context())
		started := time.Now()
		ts.srv.StartSweeps(ctx)
		time.Sleep(3 * time.Minute)
		synctest.Wait()
		cancel()
		ts.srv.sweepWG.Wait()
		at := func(minutes int) float64 { return float64(started.Add(time.Duration(minutes) * time.Minute).Unix()) }
		if want := []float64{at(1), 7, at(2), 7, at(3), 7}; !reflect.DeepEqual(asked, want) {
			t.Errorf("reaped %v, want %v", asked, want)
		}
		text := log.String()
		if strings.Count(text, "control_plane_reap_error") != 1 || strings.Count(text, "deleted_rows") != 1 || !strings.Contains(text, "deleted_rows=3") {
			t.Errorf("logged %s", text)
		}
	})
}

// TestRecordingSweepCorpus replays recordingsweep_golden: which recordings are
// past their retention. The recorder of a session that is alive has the file open.
func TestRecordingSweepCorpus(t *testing.T) {
	var retentionS int64
	var rows []struct {
		Name     string
		Ages     map[string]int `json:"ages_s"`
		Sessions map[string]SessionLifecycleState
		Deleted  []string
	}
	decodeCorpus(t, "recordingsweep", "retention_s", &retentionS)
	decodeCorpus(t, "recordingsweep", "sweeps", &rows)
	for _, row := range rows {
		dir, now := t.TempDir(), time.Unix(1_700_000_000, 0)
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			cfg.Recording.Directory, cfg.Recording.RetentionS = dir, retentionS
			deps.Clock = stoppedWall{deps.Clock, float64(now.Unix())}
		})
		for id, state := range row.Sessions {
			ts.reg.add(id, "ann", "public")
			ts.reg.statuses[id].LifecycleState = state
		}
		for name, age := range row.Ages {
			mustDo(t, os.WriteFile(filepath.Join(dir, name), nil, 0o600))
			mustDo(t, os.Chtimes(filepath.Join(dir, name), now, now.Add(-time.Duration(age)*time.Second)))
		}
		ts.srv.sweepRecordings(t.Context())
		left := filesIn(t, dir)
		deleted := []string{}
		for name := range row.Ages {
			if !slices.Contains(left, name) {
				deleted = append(deleted, name)
			}
		}
		slices.Sort(deleted)
		if !slices.Equal(deleted, row.Deleted) {
			t.Errorf("%s: deleted %q, want %q", row.Name, deleted, row.Deleted)
		}
	}
}
