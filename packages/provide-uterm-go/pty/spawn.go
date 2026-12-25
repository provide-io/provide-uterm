//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"errors"
	"math"
	"os"
	"os/exec"
	"os/user"
	"strconv"
	"syscall"

	"github.com/creack/pty"
)

// spawnedChild is a running child in a freshly-allocated PTY.
type spawnedChild struct {
	master *os.File
	// slave is the child's end, open here too for as long as the child is there.
	// macOS may drop the child's last output when it is not read within 0.6 s of
	// its end and nobody else has the terminal open.
	slave *os.File
	cmd   *exec.Cmd
}

// reap waits for the child to end and closes done.
func (s *spawnedChild) reap(done chan<- struct{}) {
	_ = s.cmd.Wait()
	_ = s.slave.Close() // the read side ends when nobody has it open
	close(done)
}

// spawnPTY opens a PTY, disables local echo, optionally drops privileges to
// resolved, and execs command. Port of connector.py's pty.openpty + fork +
// _child_exec (setsid / TIOCSCTTY / setgid / initgroups / setuid / execve),
// realized with github.com/creack/pty (which performs the openpty + setsid +
// controlling-tty dance portably) plus syscall.Credential for the uid/gid drop.
//
// SECURITY: when resolved != nil the child runs with Credential{Uid,Gid,Groups}
// set, so setgroups+setgid+setuid are applied atomically in the child before
// exec. This only succeeds when the server runs as root (setuid/setgid require
// CAP_SETUID/CAP_SETGID); as a non-root user exec fails with EPERM and the
// error is surfaced — the child is NEVER launched with the caller's privileges
// when a drop was requested (fail-closed).
func spawnPTY(
	command string,
	args []string,
	env []string,
	resolved *ResolvedUser,
	cols, rows int,
) (*spawnedChild, error) {
	//nolint:gosec // command is a validated absolute path (ValidateCommand); by design.
	c := exec.Command(command, args...)
	c.Env = env

	c.SysProcAttr = &syscall.SysProcAttr{Setsid: true, Setctty: true}
	if resolved != nil {
		uid, err := osID("uid", resolved.UID)
		if err != nil {
			return nil, err
		}
		gid, err := osID("gid", resolved.GID)
		if err != nil {
			return nil, err
		}
		c.SysProcAttr.Credential = &syscall.Credential{Uid: uid, Gid: gid, Groups: supplementaryGroups(resolved)}
	}

	master, slave, err := openPTY()
	if err != nil {
		return nil, err
	}
	// The size, and local echo off so that server-written input is not reflected
	// in the read stream (the frontend renders its own echo). Both before the
	// child starts, as in Python: macOS discards what a child that has already
	// ended wrote when the terminal's attributes are set after that.
	ws := &pty.Winsize{Rows: cells(rows), Cols: cells(cols)}
	err = errors.Join(pty.Setsize(slave, ws), setNoEcho(int(slave.Fd())))
	if err == nil {
		c.Stdin, c.Stdout, c.Stderr = slave, slave, slave
		err = c.Start()
	}
	if err != nil {
		_ = master.Close()
		_ = slave.Close()
		return nil, err
	}

	return &spawnedChild{master: master, slave: slave, cmd: c}, nil
}

// cells is n as the kernel holds a terminal's size, which has room for no more.
func cells(n int) uint16 {
	return uint16(min(max(n, 0), math.MaxUint16))
}

// setNoEcho, openPTY and userGroupIDs are disableEcho, pty.Open and
// (*user.User).GroupIds, as variables only so a test can fail them: none fails on
// a working system.
var (
	setNoEcho    = disableEcho
	openPTY      = pty.Open
	userGroupIDs = func(u *user.User) ([]string, error) { return u.GroupIds() }
)

// supplementaryGroups resolves the supplementary group ids for resolved (the Go
// analogue of os.initgroups(name, gid)). Best-effort: on any lookup failure it
// returns nil, so Credential falls back to setgroups([]) — never leaving the
// caller's supplementary groups in place.
func supplementaryGroups(resolved *ResolvedUser) []uint32 {
	u, err := user.LookupId(strconv.Itoa(resolved.UID))
	if err != nil {
		return nil
	}
	ids, err := userGroupIDs(u)
	if err != nil {
		return nil
	}
	groups := make([]uint32, 0, len(ids)+1)
	seen := map[uint32]struct{}{}
	add := func(g int) {
		gg := uint32(g) //nolint:gosec // gid is a resolved OS gid
		if _, ok := seen[gg]; ok {
			return
		}
		seen[gg] = struct{}{}
		groups = append(groups, gg)
	}
	add(resolved.GID)
	for _, s := range ids {
		if g, convErr := strconv.Atoi(s); convErr == nil {
			add(g)
		}
	}
	return groups
}
