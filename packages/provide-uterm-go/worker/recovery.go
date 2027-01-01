//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// Every SDK uses a fresh generation for each claim. The marker is a hard
// link, so a stale inode cannot be recycled while the marker still exists.
func ownerPath(path string) string {
	var nonce [16]byte
	_, _ = rand.Read(nonce[:])
	return fmt.Sprintf("%s.uterm-v1-%d-%x", path, os.Getpid(), nonce)
}

func same(path string, original os.FileInfo) bool {
	current, err := os.Lstat(path)
	return err == nil && os.SameFile(original, current)
}

func removeSame(path string, original os.FileInfo) {
	if same(path, original) {
		_ = os.Remove(path)
	}
}

var markerFormat = regexp.MustCompile("^([1-9][0-9]{0,9})-[a-f0-9]{32}$")

// Tests exercise unavailable filesystems, uncertain probes and racing claimants.
var (
	openOwnerDir = os.Open
	dialOwner    = net.DialTimeout
	claimOwner   = os.Rename
	linkOwner    = os.Link
)

func recoverSocket(path string) error {
	info, err := os.Lstat(path)
	if err != nil || info.Mode() != os.ModeSocket|0600 || !owned(info) {
		return nil
	}
	dir := filepath.Dir(path)
	folder, err := openOwnerDir(dir)
	if err != nil {
		return err
	}
	defer func() { _ = folder.Close() }()
	prefix := filepath.Base(path) + ".uterm-v1-"
	for {
		files, readErr := folder.ReadDir(32)
		if errors.Is(readErr, io.EOF) {
			return nil
		}
		if readErr != nil {
			return readErr
		}
		for _, item := range files {
			name, ok := strings.CutPrefix(item.Name(), prefix)
			match := markerFormat.FindStringSubmatch(name)
			if !ok || match == nil {
				continue
			}
			marker := filepath.Join(dir, item.Name())
			pid, e := strconv.ParseInt(match[1], 10, 32)
			if e != nil || !same(marker, info) || !errors.Is(syscall.Kill(int(pid), 0), syscall.ESRCH) {
				continue
			}
			conn, dialErr := dialOwner("unix", path, 150*time.Millisecond)
			if dialErr == nil {
				_ = conn.Close()
				return nil
			}
			if !errors.Is(dialErr, syscall.ECONNREFUSED) {
				return nil
			}
			// Exactly one contender can move this generation to its own live PID.
			claim := ownerPath(path)
			if err = claimOwner(marker, claim); err != nil {
				return err
			}
			if same(claim, info) {
				removeSame(path+".u", info)
				removeSame(path, info)
				removeSame(claim, info)
			}
			return nil
		}
	}
}
