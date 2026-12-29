//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"syscall"

	"golang.org/x/sys/unix"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
)

// Login records: a login outlives a restart of this server, whose sessions do
// not. In capture mode pam_uterm.so writes each open event into the capture
// directory before it sends it, so the logins that opened while no server
// listened are found there at startup. Port of capture_adopt.

// loginRecordName is a record's file name, with the pid of the PAM process.
var loginRecordName = regexp.MustCompile(`^uterm-cap-([0-9]+)\.login$`)

// maxLoginRecordBytes is far above any record that pam_uterm.so writes.
const maxLoginRecordBytes = 16 * 1024

// ownerOf is the user that a file belongs to. Swappable in tests, which cannot
// give one away.
var ownerOf = func(info os.FileInfo) int {
	return int(info.Sys().(*syscall.Stat_t).Uid)
}

// recordRefusal is why a record is no login, or a directory has none: one word for the log. A quiet one
// is what a login that ended without a close leaves behind.
type recordRefusal struct {
	reason string
	quiet  bool
}

// AdoptLogins creates the sessions of the logins that opened while no server was
// there, as if they opened now. Call it once, at startup, after the sessions kept
// across the restart are back: a login that has one keeps it. A record that does
// not pass, or that no session could be made of, is left where it is and counts as skipped.
func (p *PamIntegration) AdoptLogins(ctx context.Context) (adopted, skipped int) {
	dir := captureBase(p.cfg)
	if p.cfg.Mode != "capture" || dir == "" {
		return 0, 0
	}
	captures, refusal := openCaptureDir(dir)
	if refusal != nil {
		p.skipped(dir, refusal)
		return 0, 0
	}
	defer func() { _ = captures.Close() }()
	names, _ := captures.Readdirnames(-1)
	slices.Sort(names)
	for _, name := range names {
		match := loginRecordName.FindStringSubmatch(name)
		if match == nil {
			continue
		}
		ev, refusal := p.readLoginRecord(ctx, captures, dir, match[1])
		if refusal != nil {
			skipped++
			p.skipped(filepath.Join(dir, name), refusal)
			continue
		}
		if !p.onOpen(ctx, ev, true) {
			skipped++
			p.logger.Warn("pam_capture_adopt_failed", "username", ev.Username, "pid", ev.PID)
			continue
		}
		adopted++
		p.logger.Info("pam_capture_adopted", "username", ev.Username, "pid", ev.PID)
	}
	if adopted+skipped > 0 {
		p.logger.Info("pam_capture_adopt_scan_complete", "adopted", adopted, "skipped", skipped, "dir", dir)
	}
	return adopted, skipped
}

func (p *PamIntegration) skipped(path string, refusal *recordRefusal) {
	log := p.logger.Warn
	if refusal.quiet {
		log = p.logger.Debug
	}
	log("pam_capture_adopt_skipped", "path", path, "reason", refusal.reason)
}

// openCaptureDir opens the directory that has the login records. It has to be
// root's or this server's own, and not everybody's to write in; its group may,
// which is how the producers make their files.
func openCaptureDir(dir string) (*os.File, *recordRefusal) {
	captures, err := os.OpenFile(dir, os.O_RDONLY|syscall.O_DIRECTORY, 0)
	if errors.Is(err, os.ErrNotExist) {
		return nil, &recordRefusal{reason: "gone", quiet: true} // or not made yet
	}
	if err != nil {
		return nil, &recordRefusal{reason: "read_failed"}
	}
	refusal := judgeCaptureDir(captures)
	if refusal != nil {
		_ = captures.Close()
		return nil, refusal
	}
	return captures, nil
}

func judgeCaptureDir(captures *os.File) *recordRefusal {
	info, err := captures.Stat()
	if err != nil {
		return &recordRefusal{reason: "read_failed"}
	}
	if owner := ownerOf(info); owner != 0 && owner != os.Geteuid() {
		return &recordRefusal{reason: "wrong_owner"}
	}
	if info.Mode().Perm()&0o002 != 0 {
		return &recordRefusal{reason: "writable"}
	}
	return nil
}

// readLoginRecord reads the record that captures, the open directory dir, has of
// the login that process pid opened, whose capture socket must be the one beside
// it. It is trusted no further than an event that PAM sends, and must be root's:
// the directory's group can create files in it.
func (p *PamIntegration) readLoginRecord(
	ctx context.Context, captures *os.File, dir, pid string,
) (ev pty.PamEvent, refusal *recordRefusal) {
	raw, refusal := readRootFile(captures, "uterm-cap-"+pid+".login")
	if refusal != nil {
		return ev, refusal
	}
	ev, ok := pty.ParsePamEvent(ctx, raw)
	switch {
	case !ok:
		return ev, &recordRefusal{reason: "bad_json"}
	case ev.Event != "open" || ev.Mode != "capture":
		return ev, &recordRefusal{reason: "wrong_event"}
	case strconv.Itoa(ev.PID) != pid:
		return ev, &recordRefusal{reason: "pid_mismatch"}
	case ev.CaptureSocket != dir+"/uterm-cap-"+pid+".sock":
		return ev, &recordRefusal{reason: "socket_mismatch"}
	case ev.StartTicks == 0:
		return ev, &recordRefusal{reason: "no_start_ticks", quiet: true}
	case !PamLoginAlive(ev.PID, ev.StartTicks):
		return ev, &recordRefusal{reason: "login_dead", quiet: true}
	}
	id := pamSessionID(ev)
	if _, exists := p.registry.GetDefinition(ctx, id); exists {
		p.rememberLogin(ev, id) // whose close is still to come
		return ev, &recordRefusal{reason: "already_in_registry", quiet: true}
	}
	return ev, nil
}

// readRootFile reads name, a small regular file in dir that only root can write.
// It is judged by the descriptor it is read from, which was opened in the
// directory that was judged, without following a link or waiting for the other
// end of a pipe.
func readRootFile(dir *os.File, name string) ([]byte, *recordRefusal) {
	fd, err := unix.Openat(int(dir.Fd()), name, unix.O_RDONLY|unix.O_NOFOLLOW|unix.O_NONBLOCK|unix.O_CLOEXEC, 0)
	switch {
	case errors.Is(err, os.ErrNotExist):
		return nil, &recordRefusal{reason: "gone", quiet: true} // the login has just ended
	case errors.Is(err, syscall.ELOOP):
		return nil, &recordRefusal{reason: "not_regular_file"}
	case err != nil:
		return nil, &recordRefusal{reason: "read_failed"}
	}
	f := os.NewFile(uintptr(fd), name)
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		return nil, &recordRefusal{reason: "not_regular_file"}
	}
	if ownerOf(info) != 0 {
		return nil, &recordRefusal{reason: "wrong_owner"}
	}
	if info.Mode().Perm()&0o022 != 0 {
		return nil, &recordRefusal{reason: "writable"}
	}
	// What a failing disk gives of a record is not one.
	raw, _ := io.ReadAll(io.LimitReader(f, maxLoginRecordBytes+1))
	if len(raw) > maxLoginRecordBytes {
		return nil, &recordRefusal{reason: "too_large"}
	}
	return raw, nil
}
