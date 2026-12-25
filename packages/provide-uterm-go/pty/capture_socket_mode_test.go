//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"context"
	"errors"
	"math"
	"net"
	"os"
	"path/filepath"
	"strconv"
	"syscall"
	"testing"
)

const (
	notAModeMessage    = "capture socket mode must be an integer: 0o600 or 0o660"
	wrongModeMessage   = "capture socket mode must be 0o600 or 0o660, got: "
	ownerAndGroupPerms = 0o660
)

// The two modes are owner-only and owner-and-group, and those are the two a
// mode check answers with as they are, from any integer type a config map
// holds: an int from the server, an int64 from TOML, a whole float64 from JSON.
func TestCheckSocketModeAcceptsTheTwoModes(t *testing.T) {
	if OwnerOnlySocketMode != 0o600 || OwnerAndGroupSocketMode != 0o660 {
		t.Fatalf("modes = %o, %o", OwnerOnlySocketMode, OwnerAndGroupSocketMode)
	}
	for _, tc := range []struct {
		in   any
		want int
	}{
		{0o600, 0o600}, {0o660, 0o660}, {int64(0o660), 0o660}, {float64(0o660), 0o660},
	} {
		got, err := CheckSocketMode(tc.in)
		if err != nil || got != tc.want {
			t.Fatalf("CheckSocketMode(%v) = %o, %v; want %o", tc.in, got, err, tc.want)
		}
	}
}

// Any other mode is refused, quoted in octal as Python's oct() writes it.
func TestCheckSocketModeRefusesAnyOtherMode(t *testing.T) {
	for _, tc := range []struct {
		in    any
		shown string
	}{
		{0o666, "0o666"}, {0o640, "0o640"}, {0o700, "0o700"}, {0o770, "0o770"}, {0o2660, "0o2660"},
		{0, "0o0"}, {-0o600, "-0o600"}, {int64(0o644), "0o644"}, {float64(0o644), "0o644"},
	} {
		_, err := CheckSocketMode(tc.in)
		if err == nil || err.Error() != wrongModeMessage+tc.shown {
			t.Fatalf("CheckSocketMode(%v) err = %v, want %q", tc.in, err, wrongModeMessage+tc.shown)
		}
	}
}

// A value that is not an integer is refused rather than read as one.
func TestCheckSocketModeRefusesWhatIsNotAnInteger(t *testing.T) {
	for _, in := range []any{
		"0o660", "432", 432.5, true, nil, []any{432},
		// A float no int holds is not a whole number of anything: int() of
		// one is implementation-defined, and would be quoted as nonsense.
		math.Inf(1), math.Inf(-1), math.NaN(), 1e300, -1e300, 0x1p63,
	} {
		if _, err := CheckSocketMode(in); err == nil || err.Error() != notAModeMessage {
			t.Fatalf("CheckSocketMode(%#v) err = %v, want %q", in, err, notAModeMessage)
		}
	}
}

// boundPerms starts s under the most permissive umask, so any bit the bind did
// not set itself shows, and answers the socket's permissions.
func boundPerms(t *testing.T, s *CaptureSocket) os.FileMode {
	t.Helper()
	prev := syscall.Umask(0)
	err := s.Start()
	syscall.Umask(prev)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = s.Stop() })
	info, err := os.Stat(s.Path())
	if err != nil {
		t.Fatal(err)
	}
	return info.Mode().Perm()
}

func TestCaptureSocketIsOwnerOnlyByDefault(t *testing.T) {
	s, err := NewCaptureSocket(shortSocketPath(t))
	if err != nil {
		t.Fatal(err)
	}
	if perm := boundPerms(t, s); perm != 0o600 {
		t.Fatalf("perms = %o, want 600", perm)
	}
}

func TestCaptureSocketAskedForOwnerAndGroupIsBoundSo(t *testing.T) {
	s, err := NewCaptureSocketWithMode(shortSocketPath(t), ownerAndGroupPerms)
	if err != nil {
		t.Fatal(err)
	}
	if perm := boundPerms(t, s); perm != ownerAndGroupPerms {
		t.Fatalf("perms = %o, want 660", perm)
	}
}

// A mode the socket would not be bound with is refused before anything is.
func TestCaptureSocketRefusesAModeBeforeBinding(t *testing.T) {
	path := shortSocketPath(t)
	if _, err := NewCaptureSocketWithMode(path, 0o666); err == nil || err.Error() != wrongModeMessage+"0o666" {
		t.Fatalf("err = %v", err)
	}
	if _, err := os.Lstat(path); !os.IsNotExist(err) {
		t.Fatalf("something is at %s: %v", path, err)
	}
}

// A capture connector binds its socket with the mode in its config, owner-only
// when there is none, and refuses one it would not bind with when it is built.
func TestCaptureConnectorBindsWithItsMode(t *testing.T) {
	for _, tc := range []struct {
		config map[string]any
		want   os.FileMode
	}{
		{map[string]any{}, 0o600},
		{map[string]any{"socket_mode": 0o600}, 0o600},
		{map[string]any{"socket_mode": 0o660}, 0o660},
	} {
		path := shortSocketPath(t)
		tc.config["socket_path"] = path
		c, err := NewCaptureConnector("s", "n", tc.config)
		if err != nil {
			t.Fatal(err)
		}
		prev := syscall.Umask(0)
		err = c.Start(context.Background())
		syscall.Umask(prev)
		if err != nil {
			t.Fatal(err)
		}
		info, err := os.Stat(path)
		_ = c.Stop(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if perm := info.Mode().Perm(); perm != tc.want {
			t.Fatalf("config %v: perms = %o, want %o", tc.config, perm, tc.want)
		}
	}
}

func TestCaptureConnectorRefusesAModeItWouldNotBind(t *testing.T) {
	for _, tc := range []struct {
		mode any
		want string
	}{
		{0o644, wrongModeMessage + "0o644"},
		{"0o660", notAModeMessage},
	} {
		_, err := NewCaptureConnector("s", "n", map[string]any{"socket_path": "/tmp/x.sock", "socket_mode": tc.mode})
		if err == nil || err.Error() != tc.want {
			t.Fatalf("socket_mode %v: err = %v, want %q", tc.mode, err, tc.want)
		}
	}
}

// The umask is the whole process's: were it changed for a bind, a directory that
// another goroutine makes meanwhile could not be entered.
func TestBindingASocketLeavesOtherFilesAlone(t *testing.T) {
	stop, made := make(chan struct{}), make(chan error, 1)
	root := t.TempDir()
	go func() {
		for i := 0; ; i++ {
			select {
			case <-stop:
				made <- nil
				return
			default:
			}
			if err := os.MkdirAll(filepath.Join(root, strconv.Itoa(i), "below"), 0o700); err != nil {
				made <- err
				return
			}
		}
	}()
	for range 200 {
		s, err := NewCaptureSocketWithMode(shortSocketPath(t), OwnerAndGroupSocketMode)
		if err != nil {
			t.Fatal(err)
		}
		if err := s.Start(); err != nil {
			t.Fatal(err)
		}
		_ = s.Stop()
	}
	close(stop)
	if err := <-made; err != nil {
		t.Fatal(err)
	}
}

// Until its mode is set, a socket refuses every connection.
func TestNobodyConnectsBeforeTheModeIsSet(t *testing.T) {
	real := chmodSocket
	defer func() { chmodSocket = real }()
	var refused error
	chmodSocket = func(path string, mode os.FileMode) error {
		conn, err := net.Dial("unix", path)
		if err == nil {
			_ = conn.Close()
		}
		refused = err
		return real(path, mode)
	}
	s, err := NewCaptureSocket(shortSocketPath(t))
	if err != nil {
		t.Fatal(err)
	}
	if err := s.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = s.Stop() }()
	if !errors.Is(refused, syscall.ECONNREFUSED) {
		t.Fatalf("a connection before the mode was set: %v", refused)
	}
	conn, err := net.Dial("unix", s.Path())
	if err != nil {
		t.Fatal(err)
	}
	_ = conn.Close()
}

// A socket that cannot be made is an error, and leaves nothing behind.
func TestASocketThatCannotBeMade(t *testing.T) {
	real := newSocket
	defer func() { newSocket = real }()
	newSocket = func(int, int, int) (int, error) { return -1, syscall.EMFILE }
	path := shortSocketPath(t)
	if ln, err := listenWithMode(path, 0o600); ln != nil || !errors.Is(err, syscall.EMFILE) {
		t.Fatalf("%v, %v", ln, err)
	}
	if _, err := os.Lstat(path); !os.IsNotExist(err) {
		t.Fatalf("something is at %s: %v", path, err)
	}
}
