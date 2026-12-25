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
	"strconv"
	"syscall"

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

// loginRecordOwner is root, which PAM runs as and no member of the capture
// directory's group is. Swappable in tests, which are not root either.
var loginRecordOwner uint32

// recordRefusal is why a record is no login: one word for the log. A quiet one
// is what a login that ended without a close leaves behind.
type recordRefusal struct {
	reason string
	quiet  bool
}

// AdoptLogins creates the sessions of the logins that opened while no server was
// there, as if they opened now. Call it once, at startup, after the sessions kept
// across the restart are back: a login that has one keeps it. A record that does
// not pass is left where it is.
func (p *PamIntegration) AdoptLogins(ctx context.Context) (adopted, skipped int) {
	dir := captureBase(p.cfg)
	if p.cfg.Mode != "capture" || dir == "" {
		return 0, 0
	}
	// By name. No directory is one that no login has used.
	entries, _ := os.ReadDir(dir)
	for _, entry := range entries {
		match := loginRecordName.FindStringSubmatch(entry.Name())
		if match == nil {
			continue
		}
		ev, refusal := p.readLoginRecord(ctx, dir, match[1])
		if refusal != nil {
			skipped++
			log := p.logger.Warn
			if refusal.quiet {
				log = p.logger.Debug
			}
			log("pam_capture_adopt_skipped", "path", filepath.Join(dir, entry.Name()), "reason", refusal.reason)
			continue
		}
		adopted++
		p.onOpen(ctx, ev, true)
		p.logger.Info("pam_capture_adopted", "username", ev.Username, "pid", ev.PID)
	}
	if adopted+skipped > 0 {
		p.logger.Info("pam_capture_adopt_scan_complete", "adopted", adopted, "skipped", skipped, "dir", dir)
	}
	return adopted, skipped
}

// readLoginRecord reads the record of the login that process pid opened, whose
// capture socket must be the one beside it.
// It is trusted no further than an event that PAM sends, and must be root's: the
// capture directory's group can create files in it.
func (p *PamIntegration) readLoginRecord(ctx context.Context, dir, pid string) (ev pty.PamEvent, refusal *recordRefusal) {
	raw, refusal := readRootFile(filepath.Join(dir, "uterm-cap-"+pid+".login"))
	if refusal != nil {
		return ev, refusal
	}
	ev, ok := pty.ParsePamEvent(ctx, raw)
	switch {
	case !ok:
		return ev, &recordRefusal{reason: "bad_json"}
	case ev.Event != "open" || ev.Mode != "capture":
		return ev, &recordRefusal{reason: "wrong_event"}
	case ev.CaptureSocket != dir+"/uterm-cap-"+pid+".sock" || strconv.Itoa(ev.PID) != pid:
		return ev, &recordRefusal{reason: "socket_mismatch"}
	case ev.StartTicks == 0:
		return ev, &recordRefusal{reason: "no_start_ticks", quiet: true}
	case !PamLoginAlive(ev.PID, ev.StartTicks):
		return ev, &recordRefusal{reason: "login_dead", quiet: true}
	}
	if _, exists := p.registry.GetDefinition(ctx, pamSessionID(ev)); exists {
		return ev, &recordRefusal{reason: "already_in_registry", quiet: true}
	}
	return ev, nil
}

// readRootFile reads a small regular file that only root can write. It is judged
// by the descriptor it is read from, which was opened without following a link
// or waiting for the other end of a pipe.
func readRootFile(path string) ([]byte, *recordRefusal) {
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if errors.Is(err, syscall.ELOOP) {
		return nil, &recordRefusal{reason: "not_regular_file"}
	}
	if err != nil {
		return nil, &recordRefusal{reason: "read_failed"}
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		return nil, &recordRefusal{reason: "not_regular_file"}
	}
	if st, ok := info.Sys().(*syscall.Stat_t); !ok || st.Uid != loginRecordOwner {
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
