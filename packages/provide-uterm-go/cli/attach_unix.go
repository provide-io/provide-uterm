//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"errors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/worker"
	"io"
	"net"
	"os"
	"os/signal"

	"golang.org/x/sys/unix"
	xterm "golang.org/x/term"
)

var (
	pollLocal = unix.Poll
	readLocal = unix.Read
	rawLocal  = xterm.MakeRaw
)

func openWorkerToken(path string) (*os.File, error) {
	return os.OpenFile(path, os.O_RDONLY|unix.O_NOFOLLOW|unix.O_NONBLOCK, 0)
}

func attachTerminal(ctx context.Context, c net.Conn, in io.Reader, out, diagnostics io.Writer) (err error) {
	file, ok := in.(*os.File)
	if !ok {
		return errors.New("attach: expected a terminal or file descriptor for stdin")
	}
	fd := int(file.Fd())
	if xterm.IsTerminal(fd) {
		state, e := rawLocal(fd)
		if e != nil {
			return e
		}
		defer func() { err = errors.Join(err, xterm.Restore(fd, state)) }()
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	closeSocket := context.AfterFunc(ctx, func() { _ = c.Close() })
	defer closeSocket()
	// A busy worker closes before the repaint. Leave any pending input alone.
	if _, err = io.CopyN(out, c, 1); err != nil {
		if ctx.Err() != nil {
			return nil
		}
		if errors.Is(err, io.EOF) {
			return errors.New("worker is busy or unavailable")
		}
		return err
	}
	output := make(chan error, 1)
	go func() {
		_, e := io.Copy(out, c)
		if e == nil && ctx.Err() == nil {
			_, _ = io.WriteString(diagnostics, "worker disconnected (program ended or viewer fell behind)\n")
		}
		output <- e
		cancel()
	}()
	err = copyLocalKeys(ctx, c, fd)
	cancel()
	_ = c.Close()
	return errors.Join(detachResult(err), detachResult(<-output))
}

// Both directions of a duplex stream can observe our own Close.
func detachResult(err error) error {
	if errors.Is(err, net.ErrClosed) || errors.Is(err, io.ErrClosedPipe) {
		return nil
	}
	return err
}

// A finite poll keeps a detached terminal from retaining a blocked stdin reader.
func copyLocalKeys(ctx context.Context, c io.Writer, fd int) error {
	var resized chan os.Signal
	_, ok := c.(worker.Attachment)
	if ok && xterm.IsTerminal(fd) {
		resized = make(chan os.Signal, 1)
		signal.Notify(resized, unix.SIGWINCH)
		defer signal.Stop(resized)
	}
	return forwardKeys(ctx, c, fd, resized)
}

func initialSize(client worker.Attachment, in io.Reader) error {
	file, ok := in.(*os.File)
	if !ok {
		return nil
	}
	return applySize(client, int(file.Fd()))
}

func applySize(client worker.Attachment, fd int) error {
	cols, rows, err := xterm.GetSize(fd)
	if err != nil || !worker.ValidSize(cols, rows) {
		return nil
	}
	return client.Resize(cols, rows)
}

func forwardKeys(ctx context.Context, c io.Writer, fd int, resized <-chan os.Signal) error {
	var buf [4096]byte
	for ctx.Err() == nil {
		select {
		case <-resized:
			if err := applySize(c.(worker.Attachment), fd); err != nil {
				return err
			}
		default:
		}
		ready, err := pollLocal([]unix.PollFd{{Fd: int32(fd), Events: unix.POLLIN}}, 50)
		if errors.Is(err, unix.EINTR) {
			continue
		}
		if err != nil {
			return err
		}
		if ready == 0 {
			continue
		}
		n, err := readLocal(fd, buf[:])
		if errors.Is(err, unix.EINTR) || errors.Is(err, unix.EAGAIN) {
			continue
		}
		if err != nil || n == 0 {
			return err
		}
		before, _, detach := bytes.Cut(buf[:n], []byte{0x1d})
		if len(before) > 0 {
			if _, err = c.Write(before); err != nil {
				return err
			}
		}
		if detach {
			return nil
		}
	}
	return nil
}
