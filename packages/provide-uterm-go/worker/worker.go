//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"context"
	"errors"
	"io"
	"net"
	"os"
	"os/exec"
	"sync"
	"syscall"
	"time"

	"golang.org/x/sys/unix"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ptychild"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// Keep syscall failures deterministic in the fault tests.
var (
	readPTY     = unix.Read
	writePTY    = unix.Write
	pollPTY     = unix.Poll
	nonblockPTY = unix.SetNonblock
	startLink   = (*bridge.TermBridge).Start
)

type terminal struct {
	fd       int
	step     sync.Mutex // Orders hub snapshot requests with the output that produced them.
	mu       sync.Mutex // Protects emulator and attachment, never held for blocking I/O.
	emu      *workerScreen
	remote   *workerScreen
	filter   func(string) string
	stopped  bool
	local    *client
	watch    bridge.WatchFunc
	decoder  screen.UTF8Decoder
	send     chan struct{}
	changes  chan bool
	sequence uint32
	prompt   *promptRequest
}

func newTerminal(fd int) *terminal { return configuredTerminal(fd, Config{}) }
func configuredTerminal(fd int, cfg Config) *terminal {
	cols, rows := cfg.size()
	t := &terminal{
		fd:  fd,
		emu: newWorkerScreen(cols, rows), filter: cfg.RemoteOutput,
		send: make(chan struct{}, 1), changes: make(chan bool, 32),
	}
	t.emu.foreground, t.emu.background = cfg.Foreground, cfg.Background
	t.remote = t.emu
	if t.filter != nil {
		t.remote = newWorkerScreen(cols, rows)
	}
	return t
}

// Run starts one worker and waits for its program to exit. Cancelling ctx
// stops the child, waits for it and closes both attachment paths.
func Run(ctx context.Context, cfg Config) error {
	h, err := Start(ctx, cfg)
	if err != nil {
		return err
	}
	return h.Wait()
}

func (h *Host) run(ctx context.Context, cfg Config, ready chan<- struct{}) error {
	if err := cfg.Validate(); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	ln, cleanup, err := listen(cfg.Socket)
	if err != nil {
		return err
	}
	defer cleanup()
	cmd := exec.Command(cfg.Argv[0], cfg.Argv[1:]...) //nolint:gosec // Explicit local argv, never a hub command.
	cmd.Dir = cfg.Cwd
	cmd.Env = cmd.Environ()
	for name, value := range cfg.Env {
		cmd.Env = append(cmd.Env, name+"="+value)
	}
	cols, rows := cfg.size()
	master, ended, err := ptychild.Start(cmd, func(slave *os.File) error { return ptychild.Size(slave, cols, rows) })
	if err != nil {
		return err
	}
	defer func() { h.lifetime.Lock(); defer h.lifetime.Unlock(); _ = master.Close() }()
	childCtx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	t := configuredTerminal(int(master.Fd()), cfg)
	if err = nonblockPTY(t.fd, true); err != nil {
		_ = cmd.Process.Kill()
		_ = ended.Wait()
		return err
	}
	var link *bridge.TermBridge
	if cfg.Server != "" {
		link = bridge.New(bridge.Config{
			Worker: t, WorkerID: cfg.ID,
			ManagerURL: cfg.Server, BearerToken: cfg.Token,
			InputMode: "hijack", Encoding: "utf-8",
			ScreensOnRequest: true,
		})
		startLink(link, childCtx)
	}
	var tasks sync.WaitGroup
	tasks.Go(func() { t.accept(childCtx, ln, cancel, &tasks) })
	tasks.Go(func() { t.pump(childCtx, cancel) })
	h.terminal, h.ctx, h.cancel = t, childCtx, cancel
	ready <- struct{}{}
	select {
	case err = <-ended:
	case <-childCtx.Done():
		_ = cmd.Process.Kill()
		_ = ended.Wait()
		err = context.Cause(childCtx)
	}
	h.code = cmd.ProcessState.ExitCode()
	if status, ok := cmd.ProcessState.Sys().(syscall.WaitStatus); ok && status.Signaled() {
		h.code = 128 + int(status.Signal())
	}
	cancel(nil)
	_ = ln.Close()
	tasks.Wait()
	close(t.changes)
	if link != nil {
		link.Stop()
	}
	return err
}

// pump drains the PTY on exit. Non-blocking descriptors and a short poll
// interval also let cancellation interrupt a child that stopped reading.
func (t *terminal) pump(ctx context.Context, cancel context.CancelCauseFunc) {
	var buf [4096]byte
	for {
		n, err := readPTY(t.fd, buf[:])
		if n > 0 {
			t.output(buf[:n])
			continue
		}
		if err == nil || errors.Is(err, unix.EIO) {
			break
		}
		if errors.Is(err, unix.EINTR) {
			continue
		}
		if !errors.Is(err, unix.EAGAIN) {
			cancel(err)
			break
		}
		if ctx.Err() != nil {
			break
		}
		if err = waitFD(t.fd, unix.POLLIN); err != nil {
			cancel(err)
			break
		}
	}
	t.output(nil)
	t.mu.Lock()
	defer t.mu.Unlock()
	t.stopped = true
	t.detach()
}

func waitFD(fd int, event int16) error {
	_, err := pollPTY([]unix.PollFd{{Fd: int32(fd), Events: event}}, 50)
	if errors.Is(err, unix.EINTR) {
		return nil
	}
	return err
}

func (t *terminal) output(raw []byte) {
	t.step.Lock()
	defer t.step.Unlock()
	// Keep split UTF-8 characters intact when the hub connects mid-read.
	var text string
	if raw == nil {
		text = t.decoder.End()
	} else {
		text = t.decoder.Decode(raw)
	}
	t.mu.Lock()
	text, replies := t.emu.consume(text)
	if c := t.local; c != nil && t.prompt == nil && text != "" {
		c.enqueue(quoteOutput([]byte(text)))
	}
	watch := t.watch
	t.mu.Unlock()
	if replies != "" {
		// Never let a non-reading child hold the PTY pump indefinitely.
		ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
		_ = t.Send(ctx, replies)
		cancel()
	}
	if t.filter != nil && text != "" {
		text = t.filter(text)
		t.mu.Lock()
		text, _ = t.remote.consume(text)
		t.mu.Unlock()
	}
	if watch != nil && text != "" {
		watch(nil, []byte(text))
	}
}

func (t *terminal) Session() bridge.Session { return t }

// There is no automation loop to pause or step.
func (t *terminal) SetHijacked(context.Context, bool) error { return nil }
func (t *terminal) RequestStep(context.Context) error       { return nil }

// SetSize serializes the PTY and emulator resize with output and snapshots.
func (t *terminal) SetSize(_ context.Context, cols, rows int) error {
	if !ValidSize(cols, rows) {
		return errors.New("worker: terminal dimensions out of bounds")
	}
	t.step.Lock()
	defer t.step.Unlock()
	t.mu.Lock()
	defer t.mu.Unlock()
	size := unix.Winsize{Col: uint16(cols), Row: uint16(rows)}
	if err := unix.IoctlSetWinsize(t.fd, unix.TIOCSWINSZ, &size); err != nil {
		return err
	}
	t.emu.Resize(cols, rows)
	if t.remote != t.emu {
		t.remote.Resize(cols, rows)
	}
	return nil
}

func (t *terminal) InStep(do func())             { t.step.Lock(); defer t.step.Unlock(); do() }
func (t *terminal) AddWatch(fn bridge.WatchFunc) { t.mu.Lock(); defer t.mu.Unlock(); t.watch = fn }
func (t *terminal) Snapshot() map[string]any {
	t.mu.Lock()
	defer t.mu.Unlock()
	s := t.remote.GetSnapshot()
	return map[string]any{
		"ansi_repaint": paint(t.remote),
		"screen":       s.Screen, "cols": s.Cols, "rows": s.Rows,
		"cursor": s.Cursor, "screen_hash": s.ScreenHash,
		"cursor_at_end":      s.CursorAtEnd,
		"has_trailing_space": s.HasTrailingSpace,
	}
}

func (t *terminal) Send(ctx context.Context, data string) error {
	select {
	case t.send <- struct{}{}:
		defer func() { <-t.send }()
	case <-ctx.Done():
		return ctx.Err()
	}
	p := []byte(data)
	for len(p) > 0 {
		if err := ctx.Err(); err != nil {
			return err
		}
		n, err := writePTY(t.fd, p)
		switch {
		case n > 0:
			p = p[n:]
		case errors.Is(err, unix.EINTR):
			continue
		case errors.Is(err, unix.EAGAIN):
			if err = waitFD(t.fd, unix.POLLOUT); err != nil {
				return err
			}
		case err != nil:
			return err
		default:
			return io.ErrShortWrite
		}
	}
	return nil
}

type client struct {
	conn net.Conn
	out  chan []byte
}

func (t *terminal) accept(ctx context.Context, ln net.Listener, cancel context.CancelCauseFunc, tasks *sync.WaitGroup) {
	for {
		conn, err := ln.Accept()
		if err != nil {
			if ctx.Err() == nil {
				cancel(err)
			}
			return
		}
		t.mu.Lock()
		if t.stopped || t.local != nil || ctx.Err() != nil {
			t.mu.Unlock()
			_ = conn.Close()
			continue
		}
		c := &client{conn: conn, out: make(chan []byte, 16)}
		c.out <- t.repaint()
		t.local = c
		t.changed(true)
		t.mu.Unlock()
		tasks.Go(func() { t.serve(ctx, c) })
	}
}

func (t *terminal) serve(ctx context.Context, c *client) {
	local, cancel := context.WithCancel(ctx)
	defer cancel()
	done := make(chan struct{})
	go func() {
		defer close(done)
		defer cancel()
		defer func() { _ = c.conn.Close() }()
		for p := range c.out {
			_ = c.conn.SetWriteDeadline(time.Now().Add(time.Second))
			if _, err := c.conn.Write(p); err != nil {
				return
			}
		}
	}()
	var buf [4096]byte
	var input localInput
	for {
		n, err := c.conn.Read(buf[:])
		if n > 0 && input.feed(local, t, buf[:n]) != nil {
			break
		}
		if err != nil {
			break
		}
	}
	t.mu.Lock()
	if t.local == c {
		t.detach()
	}
	t.mu.Unlock()
	<-done
}
