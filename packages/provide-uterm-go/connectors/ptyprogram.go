//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"io"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	uptty "github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// newPTY builds a "pty" connector: a program of its own, run as the user that
// the config names. What the config may say and how the program is started are
// the pty package's own.
//
// Deviation from Python: its connector shows the last 32768 characters of what
// the program wrote as the screen, and takes no input while somebody holds the
// hijack, not even theirs. This one has a terminal's screen, and lets the holder
// type, as every other connector does.
func newPTY(sessionID, displayName string, config map[string]any) (*transportConnector, error) {
	program, err := uptty.NewPTYConnector(sessionID, displayName, config)
	if err != nil {
		return nil, err
	}
	cols, rows := program.Size()
	build := func() *termsession.TransportSession {
		tr := &PTYTransport{spawn: programSpawner(program)}
		connect := func(ctx context.Context) error {
			return tr.Connect(ctx, "", 0, transports.ConnectOptions{Cols: cols, Rows: rows})
		}
		return termsession.New(tr, connect, termsession.Options{
			Cols:            cols,
			Rows:            rows,
			SendEncoding:    termsession.EncodingUTF8,
			ReceiveEncoding: emulator.UTF8,
		})
	}
	return newTransportConnector(sessionID, displayName, "pty", program.Command(), configStr(config, "input_mode", "open"), build), nil
}

// programTerminal is the terminal of a program that the pty package runs.
type programTerminal struct {
	*io.PipeReader // what the program writes
	io.Writer      // what it reads
}

// programSpawner starts program, at the size that its config has.
func programSpawner(program *uptty.PTYConnector) spawnFunc {
	return func(ctx context.Context, _, _ int) (io.ReadWriteCloser, func(), error) {
		stop := func() { _ = program.Stop(context.WithoutCancel(ctx)) }
		output, sink := io.Pipe()
		program.SetOutput(sink)
		if err := program.Start(ctx); err != nil {
			stop() // whatever it had set up before that
			return nil, nil, err
		}
		return programTerminal{output, program}, stop, nil
	}
}
