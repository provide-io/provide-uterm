//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"syscall"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// loginRecord writes the record of a live login that process pid opened, changed
// as change has it, and returns its path.
func loginRecord(t *testing.T, dir string, pid int, change func(map[string]any)) string {
	t.Helper()
	record := map[string]any{
		"event": "open", "mode": "capture", "username": "alice", "tty": "/dev/pts/1", "pid": pid,
		"capture_socket": fmt.Sprintf("%s/uterm-cap-%d.sock", dir, pid), "start_ticks": 1000 + pid,
	}
	if change != nil {
		change(record)
	}
	raw, err := json.Marshal(record)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, fmt.Sprintf("uterm-cap-%d.login", pid))
	if err := os.WriteFile(path, append(raw, '\n'), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

// liveLogins has every process alive since 1000+pid, and records be this user's.
func liveLogins(t *testing.T) {
	t.Helper()
	ticks, owner := pamProcessStartTicks, loginRecordOwner
	t.Cleanup(func() { pamProcessStartTicks, loginRecordOwner = ticks, owner })
	pamProcessStartTicks = func(pid int) (int64, bool) { return int64(1000 + pid), true }
	loginRecordOwner = uint32(os.Geteuid())
}

func captureIn(dir string) serverconfig.PamConfig {
	return serverconfig.PamConfig{Mode: "capture", CaptureSocketDir: &dir, CaptureOwner: "pam_user"}
}

func TestLoginsFoundAtStartupGetTheirSessions(t *testing.T) {
	liveLogins(t)
	dir := t.TempDir()
	loginRecord(t, dir, 7, nil)
	loginRecord(t, dir, 5, nil)
	loginRecord(t, dir, 6, nil)
	for _, name := range []string{"uterm-cap-8.sock", "x-uterm-cap-8.login", "uterm-cap-8.login.tmp"} {
		if err := os.WriteFile(filepath.Join(dir, name), nil, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	reg, log := newFakeRegistry(), &recordingLogger{}
	reg.add("pam-alice-capture-6-1006", "alice", "private")
	notify := filepath.Join(dir, "notify.sock")
	pi := NewPamIntegration(serverconfig.PamConfig{Mode: "capture", NotifySocket: &notify, CaptureOwner: "pam_user"}, reg, nil, log)
	if adopted, skipped := pi.AdoptLogins(context.Background()); adopted != 2 || skipped != 1 {
		t.Errorf("adopted %d, skipped %d", adopted, skipped)
	}
	ids := []any{}
	for _, payload := range reg.created {
		ids = append(ids, payload["session_id"], payload["owner"])
	}
	if want := []any{"pam-alice-capture-5-1005", "alice", "pam-alice-capture-7-1007", "alice"}; !reflect.DeepEqual(ids, want) {
		t.Errorf("created %v, want %v", ids, want)
	}
	if !log.has("pam_capture_adopt_scan_complete") || !log.has("pam_capture_adopted") {
		t.Errorf("logged %v", log.msgs)
	}
	// The close of an adopted login finds the session, whatever /proc says then.
	pamProcessStartTicks = func(int) (int64, bool) { return 0, false }
	pi.onClose(context.Background(), pty.PamEvent{Event: "close", Username: "alice", PID: 5, Mode: "capture"})
	if want := []string{"pam-alice-capture-5-1005"}; !reflect.DeepEqual(reg.deleted, want) {
		t.Errorf("closed %v", reg.deleted)
	}
}

func TestARecordThatIsNoLoginIsLeftAlone(t *testing.T) {
	liveLogins(t)
	set := func(key string, value any) func(map[string]any) {
		return func(record map[string]any) { record[key] = value }
	}
	for _, row := range []struct {
		reason string
		quiet  bool
		make   func(dir string) string
	}{
		{"bad_json", false, func(dir string) string { return loginRecord(t, dir, 5, set("username", "")) }},
		{"wrong_event", false, func(dir string) string { return loginRecord(t, dir, 5, set("event", "close")) }},
		{"wrong_event", false, func(dir string) string { return loginRecord(t, dir, 5, set("mode", "notify")) }},
		{"socket_mismatch", false, func(dir string) string { return loginRecord(t, dir, 5, set("capture_socket", "/run/other.sock")) }},
		{"socket_mismatch", false, func(dir string) string { return loginRecord(t, dir, 5, set("pid", 6)) }},
		{"no_start_ticks", true, func(dir string) string { return loginRecord(t, dir, 5, set("start_ticks", nil)) }},
		{"login_dead", true, func(dir string) string { return loginRecord(t, dir, 5, set("start_ticks", 1006)) }},
		{"writable", false, func(dir string) string {
			path := loginRecord(t, dir, 5, nil)
			mustDo(t, os.Chmod(path, 0o620))
			return path
		}},
		{"too_large", false, func(dir string) string {
			return loginRecord(t, dir, 5, set("tty", strings.Repeat("x", maxLoginRecordBytes)))
		}},
		{"read_failed", false, func(dir string) string {
			path := loginRecord(t, dir, 5, nil)
			mustDo(t, os.Chmod(path, 0))
			return path
		}},
		{"not_regular_file", false, func(dir string) string {
			path := loginRecord(t, dir, 5, nil)
			mustDo(t, os.Rename(path, path+".real"))
			mustDo(t, os.Symlink(path+".real", path))
			return path
		}},
		{"not_regular_file", false, func(dir string) string {
			path := filepath.Join(dir, "uterm-cap-5.login")
			mustDo(t, syscall.Mkfifo(path, 0o600))
			return path
		}},
		{"not_regular_file", false, func(dir string) string {
			path := filepath.Join(dir, "uterm-cap-5.login")
			mustDo(t, os.Mkdir(path, 0o700))
			return path
		}},
	} {
		dir := t.TempDir()
		path := row.make(dir)
		reg := newFakeRegistry()
		pi := newPamIntegration(captureIn(dir), reg)
		_, refusal := pi.readLoginRecord(context.Background(), dir, "5")
		if refusal == nil || refusal.reason != row.reason || refusal.quiet != row.quiet {
			t.Errorf("want %s: %+v", row.reason, refusal)
		}
		if adopted, skipped := pi.AdoptLogins(context.Background()); adopted != 0 || skipped != 1 || reg.created != nil {
			t.Errorf("%s: adopted %d, skipped %d", row.reason, adopted, skipped)
		}
		if _, err := os.Lstat(path); err != nil {
			t.Errorf("%s: the record is gone: %v", row.reason, err)
		}
	}
	// A member of the directory's group can write a record, but not as root.
	loginRecordOwner++
	dir := t.TempDir()
	path := loginRecord(t, dir, 5, nil)
	if _, refusal := readRootFile(path); refusal == nil || refusal.reason != "wrong_owner" {
		t.Errorf("another user's record: %+v", refusal)
	}
}

func TestOnlyACaptureServerLooksForLogins(t *testing.T) {
	liveLogins(t)
	dir := t.TempDir()
	loginRecord(t, dir, 5, nil)
	notifies := captureIn(dir)
	notifies.Mode = "notify"
	for name, cfg := range map[string]serverconfig.PamConfig{
		"notify mode": notifies, "no directory": {Mode: "capture"}, "a directory not made yet": captureIn(dir + "/none"),
	} {
		if adopted, skipped := newPamIntegration(cfg, newFakeRegistry()).AdoptLogins(context.Background()); adopted+skipped != 0 {
			t.Errorf("%s: adopted %d, skipped %d", name, adopted, skipped)
		}
	}
}

func mustDo(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}
