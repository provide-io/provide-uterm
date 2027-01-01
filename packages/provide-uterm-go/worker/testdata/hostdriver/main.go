//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Command hostdriver exercises the public worker SDK over the shared JSON test transport.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/worker"
)

type event = map[string]any

func main() {
	if len(os.Args) < 3 {
		fmt.Fprintln(os.Stderr, "expected SOCKET PROGRAM [ARG ...]")
		os.Exit(2)
	}
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() error {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	h, err := worker.Start(ctx, worker.Config{ID: "outside", Socket: os.Args[1], Argv: os.Args[2:]})
	if err != nil {
		return err
	}
	defer func() { _ = h.Shutdown(ctx) }()
	commands := make(chan string)
	go func() {
		defer close(commands)
		scanner := bufio.NewScanner(os.Stdin)
		for scanner.Scan() {
			select {
			case commands <- scanner.Text():
			case <-ctx.Done():
				return
			}
		}
	}()
	out := json.NewEncoder(os.Stdout)
	if err := out.Encode(event{"event": "ready"}); err != nil {
		return err
	}
	changes := h.AttachmentChanges()
	for {
		var reply event
		select {
		case attached, ok := <-changes:
			if !ok {
				_ = h.Wait()
				code, _ := h.ExitCode()
				return out.Encode(event{"event": "exit", "code": code})
			}
			reply = event{"event": "attach", "attached": attached}
		case cmd, ok := <-commands:
			if !ok {
				return nil
			}
			switch cmd {
			case "snapshot":
				s := h.Snapshot()
				reply = event{"event": "snapshot", "screen": s.Screen, "screen_hash": s.ScreenHash, "cols": s.Cols, "rows": s.Rows, "cursor": s.Cursor}
			case "send", "stop":
				b := byte('H')
				if cmd == "stop" {
					b = 'Q'
				}
				if err := h.Send(ctx, []byte{b}); err != nil {
					return err
				}
				continue
			case "prompt":
				limit, stop := context.WithTimeout(ctx, 10*time.Second)
				key, _ := h.Prompt(limit, "Choose?")
				stop()
				reply = event{"event": "key", "key": nil}
				if key != "" {
					reply["key"] = key
				}
			default:
				return fmt.Errorf("unknown host command")
			}
		}
		if err := out.Encode(reply); err != nil {
			return err
		}
	}
}
