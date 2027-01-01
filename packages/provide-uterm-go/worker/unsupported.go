//go:build !unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"context"
	"errors"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
)

var errUnsupported = errors.New("worker: PTY and local attachment require Unix")

func checkPath(string) error                             { return errUnsupported }
func Run(context.Context, Config) error                  { return errUnsupported }
func Attach(context.Context, string) (Attachment, error) { return nil, errUnsupported }

// Host keeps the SDK portable. Start returns an error on platforms without Unix PTYs.
type Host struct{}

func Start(context.Context, Config) (*Host, error)           { return nil, errUnsupported }
func (*Host) Wait() error                                    { return errUnsupported }
func (*Host) Shutdown(context.Context) error                 { return errUnsupported }
func (*Host) Snapshot() session.Snapshot                     { return session.Snapshot{} }
func (*Host) Attached() bool                                 { return false }
func (*Host) Send(context.Context, []byte) error             { return errUnsupported }
func (*Host) Resize(int, int) error                          { return errUnsupported }
func (*Host) ExitCode() (int, bool)                          { return 0, false }
func (*Host) Prompt(context.Context, string) (string, error) { return "", errUnsupported }
func (*Host) AttachmentChanges() <-chan bool                 { ch := make(chan bool); close(ch); return ch }
