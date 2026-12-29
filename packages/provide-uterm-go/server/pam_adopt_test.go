//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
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

// liveLogins has every process alive since 1000+pid, and this user be root.
func liveLogins(t *testing.T) {
	t.Helper()
	ticks, owner := pamProcessStartTicks, ownerOf
	t.Cleanup(func() { pamProcessStartTicks, ownerOf = ticks, owner })
	pamProcessStartTicks = func(pid int) (int64, bool) { return int64(1000 + pid), true }
	ownerOf = func(os.FileInfo) int { return 0 }
}

// Only the directory may belong to the server. Keep the corpus's other
// directory owner distinct even when the runner itself has that numeric UID.
func loginDirectoryOwner(uid, server int) int {
	switch uid {
	case 0:
		return 0
	case 1000:
		return server
	default:
		return server + 1
	}
}

func TestLoginDirectoryOwner(t *testing.T) {
	for _, server := range []int{0, 1000, 1001} {
		if loginDirectoryOwner(0, server) != 0 || loginDirectoryOwner(1000, server) != server {
			t.Errorf("wrong root or server owner for runner %d", server)
		}
		if other := loginDirectoryOwner(1001, server); other == 0 || other == server {
			t.Errorf("other owner %d overlaps root or runner %d", other, server)
		}
	}
}

// TestLoginRecordCorpus replays security_platform_golden.json: which records are
// root's word, by the file, by the directory it is in and by the pid it names.
func TestLoginRecordCorpus(t *testing.T) {
	var rows []struct {
		Name      string
		Directory struct {
			Mode string
			UID  int
		}
		Record struct {
			Kind, Mode     string
			PID, Size, UID int
		}
		Adopted bool
	}
	decodeCorpus(t, "security_platform", "login_records", &rows)
	const pid = 4242
	mode := func(octal string) uint32 {
		bits, err := strconv.ParseUint(octal, 8, 32)
		mustDo(t, err)
		return uint32(bits)
	}
	liveLogins(t)
	for _, row := range rows {
		ownerOf = func(info os.FileInfo) int {
			if info.Name() == "captures" {
				return loginDirectoryOwner(row.Directory.UID, os.Geteuid())
			}
			return row.Record.UID
		}
		dir := filepath.Join(t.TempDir(), "captures")
		mustDo(t, os.Mkdir(dir, 0o700))
		path := loginRecord(t, dir, pid, func(record map[string]any) { record["pid"] = row.Record.PID })
		if row.Record.Size > 0 {
			raw, err := os.ReadFile(path)
			mustDo(t, err)
			mustDo(t, os.WriteFile(path, append(raw, strings.Repeat(" ", row.Record.Size-len(raw))...), 0o600))
		}
		switch row.Record.Kind {
		case "symlink":
			mustDo(t, os.Rename(path, dir+"/elsewhere"))
			mustDo(t, os.Symlink(dir+"/elsewhere", path))
		case "directory":
			mustDo(t, os.Remove(path))
			mustDo(t, os.Mkdir(path, 0o700))
		case "fifo":
			mustDo(t, os.Remove(path))
			mustDo(t, syscall.Mkfifo(path, 0o600))
		}
		mustDo(t, syscall.Chmod(path, mode(row.Record.Mode)))
		mustDo(t, syscall.Chmod(dir, mode(row.Directory.Mode)))
		reg := newFakeRegistry()
		adopted, _ := newPamIntegration(captureIn(dir), reg).AdoptLogins(context.Background())
		if (adopted == 1) != row.Adopted || len(reg.created) != adopted {
			t.Errorf("%s: adopted %d, created %v", row.Name, adopted, reg.created)
		}
	}
}

// Records in a directory that others control are not even looked at, and the
// operator is told.
func TestADirectoryThatOthersControlIsNotRead(t *testing.T) {
	liveLogins(t)
	for reason, spoil := range map[string]func(dir string) string{
		"wrong_owner": func(dir string) string {
			ownerOf = func(os.FileInfo) int { return os.Geteuid() + 1 }
			return dir
		},
		"writable": func(dir string) string {
			ownerOf = func(os.FileInfo) int { return 0 }
			mustDo(t, os.Chmod(dir, 0o702)) //nolint:gosec // the point of the test
			return dir
		},
		"read_failed": func(dir string) string { return loginRecord(t, dir, 6, nil) },
	} {
		dir := t.TempDir()
		loginRecord(t, dir, 5, nil)
		log := &recordingLogger{}
		pi := NewPamIntegration(captureIn(spoil(dir)), newFakeRegistry(), nil, nil, log)
		if adopted, skipped := pi.AdoptLogins(context.Background()); adopted+skipped != 0 || !log.has("pam_capture_adopt_skipped") {
			t.Errorf("%s: adopted %d, skipped %d, logged %v", reason, adopted, skipped, log.msgs)
		}
		if _, refusal := openCaptureDir(captureBase(pi.cfg)); refusal == nil || refusal.reason != reason {
			t.Errorf("%s: %+v", reason, refusal)
		}
	}
}

func captureIn(dir string) serverconfig.PamConfig {
	return serverconfig.PamConfig{Mode: "capture", CaptureSocketDir: &dir, CaptureOwner: "pam_user"}
}

// A login that no session could be made of is not counted as adopted.
func TestALoginWithoutASessionIsSkipped(t *testing.T) {
	liveLogins(t)
	dir := t.TempDir()
	loginRecord(t, dir, 7, nil)
	reg, log := newFakeRegistry(), &recordingLogger{}
	reg.createErr = errors.New("no room")
	notify := filepath.Join(dir, "notify.sock")
	pi := NewPamIntegration(serverconfig.PamConfig{Mode: "capture", NotifySocket: &notify}, reg, nil, nil, log)
	if adopted, skipped := pi.AdoptLogins(context.Background()); adopted != 0 || skipped != 1 || !log.has("pam_capture_adopt_failed") {
		t.Errorf("adopted %d, skipped %d: %v", adopted, skipped, log.msgs)
	}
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
	pi := NewPamIntegration(serverconfig.PamConfig{Mode: "capture", NotifySocket: &notify, CaptureOwner: "pam_user"}, reg, nil, nil, log)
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
	// The close of a login finds the session, whatever /proc says then: of an
	// adopted one, and of one whose session was there from before the restart.
	pamProcessStartTicks = func(int) (int64, bool) { return 0, false }
	for _, pid := range []int{5, 6} {
		pi.onClose(context.Background(), pty.PamEvent{Event: "close", Username: "alice", PID: pid, Mode: "capture"})
	}
	if want := []string{"pam-alice-capture-5-1005", "pam-alice-capture-6-1006"}; !reflect.DeepEqual(reg.deleted, want) {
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
		{"pid_mismatch", false, func(dir string) string { return loginRecord(t, dir, 5, set("pid", 6)) }},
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
		{"gone", true, func(dir string) string { return dir }},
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
		captures, refusal := openCaptureDir(dir)
		if refusal != nil {
			t.Fatalf("%s: %+v", row.reason, refusal)
		}
		_, refusal = pi.readLoginRecord(context.Background(), captures, dir, "5")
		if refusal == nil || refusal.reason != row.reason || refusal.quiet != row.quiet {
			t.Errorf("want %s: %+v", row.reason, refusal)
		}
		mustDo(t, captures.Close())
		if adopted, skipped := pi.AdoptLogins(context.Background()); adopted != 0 || (skipped != 1) != (row.reason == "gone") || reg.created != nil {
			t.Errorf("%s: adopted %d, skipped %d", row.reason, adopted, skipped)
		}
		if _, err := os.Lstat(path); err != nil {
			t.Errorf("%s: the record is gone: %v", row.reason, err)
		}
	}
}

func TestACaptureDirThatCannotBeJudged(t *testing.T) {
	captures, refusal := openCaptureDir(t.TempDir())
	if refusal != nil {
		t.Fatalf("%+v", refusal)
	}
	mustDo(t, captures.Close())
	if refusal := judgeCaptureDir(captures); refusal == nil || refusal.reason != "read_failed" {
		t.Errorf("%+v", refusal)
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
