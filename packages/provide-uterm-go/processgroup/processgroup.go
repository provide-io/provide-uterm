//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package processgroup signals whole process groups, for the children this
// process leads one by.
package processgroup

import (
	"os"
	"strconv"
	"syscall"
	"time"
)

// killedGrace is how long KillTheRest watches a group until nobody is left, and
// killedPoll how often it looks.
const (
	killedGrace = 10 * time.Second
	killedPoll  = 20 * time.Millisecond
)

// KillTheRest kills the group that leader leads, or led, until nobody lives in
// it, for 10 seconds at most.
//
// A signal reaches the processes a group has at one moment. The child of one that
// is forking just then is not among them, and lives on when its parent dies (seen
// on macOS: the kernel completes the fork). While it does, the group's number is
// not given away.
func KillTheRest(leader int) {
	retryCleanup(func(deadline time.Time) bool {
		return Signal(leader, syscall.SIGKILL) == nil && Alive(leader, deadline)
	})
}

// retryCleanup gives every attempt the same deadline, including the time
// spent checking the process table.
func retryCleanup(stillAlive func(time.Time) bool) {
	deadline := time.Now().Add(killedGrace)
	for stillAlive(deadline) && time.Now().Before(deadline) {
		time.Sleep(killedPoll)
	}
}

// Alive reports whether anybody lives in the group. The dead that nobody has
// reaped do not count. If that takes until deadline to find out, somebody is taken
// to live.
func Alive(leader int, deadline time.Time) bool {
	return Signal(leader, 0) == nil && somebodyLives(leader, deadline)
}

// somebodyLives looks for a living member in the process table. Linux finds a
// group for as long as one of its dead is not reaped. For an orphan that is up to
// the first process, which in a container is often no init and never does it. A
// host without /proc (macOS) does not find such a group.
func somebodyLives(leader int, deadline time.Time) bool {
	processes, err := os.ReadDir(procRoot)
	if err != nil {
		return true
	}
	for _, process := range processes {
		if !time.Now().Before(deadline) {
			return true
		}
		pid, _ := strconv.Atoi(process.Name()) // what is no process gives 0, which is none either
		if stat, ok := ProcStat(pid); ok && livesIn(stat, leader) {
			return true
		}
	}
	return false
}

// livesIn reports whether the fields that [ProcStat] gave, "state ppid pgrp ...",
// are of a living member of the group.
func livesIn(stat []string, leader int) bool {
	const state, group = 0, 2
	if len(stat) <= group || stat[group] != strconv.Itoa(leader) {
		return false
	}
	return stat[state] != "Z" && stat[state] != "X" && stat[state] != "x"
}
